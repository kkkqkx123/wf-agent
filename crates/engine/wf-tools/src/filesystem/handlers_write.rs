//! Write-side filesystem operations: file creation, in-place edits, the
//! checkpoint write gate and precise change notifications.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::{tag_detail, ToolError, ToolResult, NOT_FOUND_TAG};
use crate::executor::trait_def::ToolExecutionContext;
use wf_types::config::file_scope::scope_path_contains;

use super::{
    edit_diff::{
        apply_edits_collecting, apply_edits_to_content, compute_edit_diff, detect_line_ending,
        nearest_line, normalize_to_lf, restore_line_endings, strip_bom, EditApplyError, EditPair,
        UTF8_BOM,
    },
    mutation_queue::lock_for_file,
    require_string, FsToolHandlers,
};

impl FsToolHandlers {
    pub(super) fn finish_write_gate(
        &self,
        tool: &str,
        admitted: &Path,
        ctx: &ToolExecutionContext,
        want_write: bool,
        lexical: &str,
    ) -> ToolResult<PathBuf> {
        if !want_write {
            return Ok(admitted.to_path_buf());
        }
        // Writes converge on the write and checkpoint intersection: a path
        // inside the write prefixes but outside the checkpoint prefixes
        // would report success while recording drops it as out of scope,
        // leaving an unrestorable side effect. Fail closed instead.
        let Some(scope) = ctx.file_scope.as_ref() else {
            return Ok(admitted.to_path_buf());
        };
        let admitted_str = admitted.to_string_lossy().to_string();
        let in_untracked = scope
            .untracked_write_prefixes
            .iter()
            .any(|bound| scope_path_contains(bound, &admitted_str));
        let tracked = in_untracked
            || (scope
                .checkpoint_prefixes
                .iter()
                .any(|bound| scope_path_contains(bound, &admitted_str))
                && scope
                    .checkpoint_prefixes
                    .iter()
                    .any(|bound| scope_path_contains(bound, lexical)));
        if !tracked {
            tracing::warn!(
                execution = %ctx.execution_id,
                path = %admitted.display(),
                "filesystem scope violation: write outside checkpoint prefixes"
            );
            let guidance = self.scope_guidance(ctx, "write");
            return self.scope_violation(
                tool,
                ctx,
                format!(
                    "path '{}' is outside checkpoint-tracked directories: writes must stay inside checkpoint prefixes so they can be restored.{}",
                    admitted.display(),
                    guidance
                ),
                admitted.to_path_buf(),
                true,
            );
        }
        Ok(admitted.to_path_buf())
    }

    /// write_file: write content, creating parent directories as needed.
    /// On success reports a precise change (created vs modified by prior
    /// existence) through the context observer, immediately after the disk
    /// write. The file lock serializes against concurrent edits so the
    /// existence probe and the write observe one ordering.
    pub fn write_file(&self, parameters: &Value, ctx: &ToolExecutionContext) -> ToolResult<Value> {
        super::check_cancelled(ctx, "write_file")?;
        let path_str = require_string(parameters, "path")?;
        let content = require_string(parameters, "content")?;
        let resolved = self.resolve_scoped(path_str, ctx);
        let path = self.ensure_in_scope("write_file", &resolved, ctx, true)?;

        if self.is_write_protected(&path) {
            return Err(ToolError::ExecutionError(tag_detail(
                "write_protected",
                format!(
                    "write blocked: '{}' is protected. Ask for approval or target another path.",
                    path.display()
                ),
            )));
        }

        let file_lock = lock_for_file(&path);
        let _guard = file_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let existed = path.exists();
        let current_hash = std::fs::read(&path)
            .ok()
            .map(|bytes| wf_checkpoint::sha256_hex(&bytes));
        let preflight = crate::workspace::preflight_write(
            ctx,
            &path,
            current_hash.as_deref(),
            "write_file",
            crate::workspace::force_requested(parameters),
        )?;
        let warning = crate::workspace::warning_text(&preflight);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                ToolError::ExecutionError(format!(
                    "Failed to create directory '{}': {}",
                    parent.display(),
                    e
                ))
            })?;
        }

        std::fs::write(&path, content).map_err(|e| {
            ToolError::ExecutionError(format!("Failed to write '{}': {}", path.display(), e))
        })?;
        crate::workspace::record_write(
            ctx,
            &path,
            &wf_checkpoint::sha256_hex(content.as_bytes()),
            "write_file",
        );

        let op = if existed {
            wf_types::effect::FileOperation::Modified
        } else {
            wf_types::effect::FileOperation::Created
        };
        notify_precise(ctx, &path, op);

        let warning_suffix = if warning.is_empty() {
            String::new()
        } else {
            format!("\n{warning}")
        };
        Ok(Value::String(format!(
            "Successfully wrote to {}{}{}",
            path.display(),
            self.unrestorable_note(ctx, &path).unwrap_or(""),
            warning_suffix
        )))
    }

    /// Collect the requested replacements from either the single-pair or
    /// the batch shape. The two shapes cannot be mixed, and the batch
    /// shape requires at least one entry. Models sometimes serialize the
    /// batch as a JSON string or send one replacement object instead of
    /// a one-element array; both spellings are normalized here.
    fn pending_edits(parameters: &Value) -> ToolResult<Vec<EditPair>> {
        match Self::edits_items(parameters)? {
            Some(items) => {
                if parameters.get("old_string").is_some() || parameters.get("new_string").is_some()
                {
                    return Err(ToolError::ValidationFailed(
                        "edit_file accepts either old_string/new_string or edits, not both".into(),
                    ));
                }
                if items.is_empty() {
                    return Err(ToolError::ValidationFailed(
                        "edits must contain at least one replacement".into(),
                    ));
                }
                items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let old =
                            item.get("old_string")
                                .and_then(Value::as_str)
                                .ok_or_else(|| {
                                    ToolError::ValidationFailed(format!(
                                        "edits[{index}].old_string must be a string"
                                    ))
                                })?;
                        let new =
                            item.get("new_string")
                                .and_then(Value::as_str)
                                .ok_or_else(|| {
                                    ToolError::ValidationFailed(format!(
                                        "edits[{index}].new_string must be a string"
                                    ))
                                })?;
                        if old.is_empty() {
                            return Err(ToolError::ValidationFailed(format!(
                                "edits[{index}].old_string must not be empty"
                            )));
                        }
                        Ok(EditPair {
                            old_text: normalize_to_lf(old),
                            new_text: normalize_to_lf(new),
                        })
                    })
                    .collect()
            }
            None => {
                let old_string = require_string(parameters, "old_string")?;
                let new_string = require_string(parameters, "new_string")?;
                if old_string.is_empty() {
                    return Err(ToolError::ValidationFailed(
                        "old_string must not be empty".into(),
                    ));
                }
                Ok(vec![EditPair {
                    old_text: normalize_to_lf(old_string),
                    new_text: normalize_to_lf(new_string),
                }])
            }
        }
    }

    /// Normalize the `edits` parameter to a replacement list. Accepts an
    /// array, a single replacement object, or a JSON string of either.
    fn edits_items(parameters: &Value) -> ToolResult<Option<Vec<Value>>> {
        match parameters.get("edits") {
            None => Ok(None),
            Some(Value::Array(items)) => Ok(Some(items.clone())),
            Some(Value::Object(_)) => Ok(Some(vec![parameters["edits"].clone()])),
            Some(Value::String(raw)) => {
                let parsed: Value = serde_json::from_str(raw).map_err(|_| {
                    ToolError::ValidationFailed(
                        "edits must be an array of replacements or a single replacement object"
                            .into(),
                    )
                })?;
                match parsed {
                    Value::Array(items) => Ok(Some(items)),
                    Value::Object(_) => Ok(Some(vec![parsed])),
                    _ => Err(ToolError::ValidationFailed(
                        "edits must be an array of replacements or a single replacement object"
                            .into(),
                    )),
                }
            }
            Some(_) => Err(ToolError::ValidationFailed(
                "edits must be an array of replacements".into(),
            )),
        }
    }

    /// edit_file: exact string replacement of one pair or a batch of
    /// non-overlapping replacements applied atomically. Every replacement
    /// is matched against the original content; fuzzy matching tolerates
    /// insignificant whitespace and typographic differences. Matching and
    /// application share the preview kernel so dry runs cannot drift from
    /// the write. On success reports a precise modification through the
    /// observer and returns the unified diff of the change for display.
    pub fn edit_file(&self, parameters: &Value, ctx: &ToolExecutionContext) -> ToolResult<Value> {
        super::check_cancelled(ctx, "edit_file")?;
        let file_path = require_string(parameters, "path")?;
        let resolved = self.resolve_scoped(file_path, ctx);
        let path = self.ensure_in_scope("edit_file", &resolved, ctx, true)?;

        if self.is_write_protected(&path) {
            return Err(ToolError::ExecutionError(tag_detail(
                "write_protected",
                format!(
                    "write blocked: '{}' is protected. Ask for approval or target another path.",
                    path.display()
                ),
            )));
        }

        // Serialize against concurrent edits of the same file so the
        // read-modify-write cycle observes one ordering.
        let file_lock = lock_for_file(&path);
        let _guard = file_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let raw_content = std::fs::read_to_string(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                ToolError::ExecutionError(tag_detail(
                    NOT_FOUND_TAG,
                    format!(
                        "file '{}' does not exist (use write_file to create it).",
                        path.display()
                    ),
                ))
            } else {
                ToolError::ExecutionError(format!("Failed to read '{}': {}", path.display(), e))
            }
        })?;
        let current_hash = wf_checkpoint::sha256_hex(raw_content.as_bytes());
        let preflight = crate::workspace::preflight_write(
            ctx,
            &path,
            Some(&current_hash),
            "edit_file",
            crate::workspace::force_requested(parameters),
        )?;
        let warning = crate::workspace::warning_text(&preflight);
        super::check_cancelled(ctx, "edit_file")?;

        // Models never include the invisible BOM in edit text, and may use
        // LF while the file uses CRLF: match in normalized space and
        // restore the original form on write.
        let pending = Self::pending_edits(parameters)?;
        let batch = pending.len() > 1;

        let had_bom = raw_content.starts_with(UTF8_BOM);
        let content = strip_bom(&raw_content);
        let original_ending = detect_line_ending(content);
        let normalized_content = normalize_to_lf(content);

        // Resolution and application share the preview kernel. A batch
        // reports every unusable entry at once so one repair round covers
        // them all; a single replacement keeps its focused message.
        let new_normalized_content = if batch {
            match apply_edits_collecting(&normalized_content, &pending) {
                Ok(applied) => applied,
                Err(errors) => {
                    return Err(aggregate_edit_error(
                        &path,
                        &normalized_content,
                        &pending,
                        &errors,
                    ))
                }
            }
        } else {
            match apply_edits_to_content(&normalized_content, &pending) {
                Ok(applied) => applied,
                Err(EditApplyError::Empty { .. }) => {
                    return Err(ToolError::ValidationFailed(
                        "old_string must not be empty".to_string(),
                    ));
                }
                Err(EditApplyError::Duplicate { count, .. }) => {
                    return Err(ToolError::ExecutionError(tag_detail(
                        "patch_failed",
                        format!(
                            "old_string matches {count} places in '{}'. Add more context to old_string to make it unique.",
                            path.display()
                        ),
                    )));
                }
                Err(EditApplyError::NotFound { .. }) => {
                    return Err(ToolError::ExecutionError(tag_detail(
                        "patch_failed",
                        format!(
                            "old_string not found in '{}'{}. Provide more context in old_string to make it unique, or use apply_diff for complex edits.",
                            path.display(),
                            nearest_hint(&normalized_content, &pending[0].old_text)
                        ),
                    )));
                }
                Err(EditApplyError::Overlap { first, second }) => {
                    return Err(ToolError::ExecutionError(format!(
                        "edits[{first}] and edits[{second}] overlap in '{}'. Merge them into one edit or target disjoint regions.",
                        path.display()
                    )));
                }
            }
        };
        if new_normalized_content == normalized_content {
            return Err(ToolError::ExecutionError(format!(
                "No changes made to '{}'. The replacement produced identical content.",
                path.display()
            )));
        }
        super::check_cancelled(ctx, "edit_file")?;

        let mut final_content = restore_line_endings(&new_normalized_content, original_ending);
        if had_bom {
            final_content.insert(0, UTF8_BOM);
        }
        std::fs::write(&path, &final_content).map_err(|e| {
            ToolError::ExecutionError(format!("Failed to write '{}': {}", path.display(), e))
        })?;
        crate::workspace::record_write(
            ctx,
            &path,
            &wf_checkpoint::sha256_hex(final_content.as_bytes()),
            "edit_file",
        );

        notify_precise(ctx, &path, wf_types::effect::FileOperation::Modified);

        let edit_diff = compute_edit_diff(&normalized_content, &new_normalized_content);
        let replaced = pending.len();
        let mut payload = serde_json::json!({
            "success": true,
            "path": path.display().to_string(),
            "replaced": replaced,
            "display": format!(
                "Edited {}: replaced {} occurrence(s){}{}",
                path.display(),
                replaced,
                self.unrestorable_note(ctx, &path).unwrap_or(""),
                if warning.is_empty() { String::new() } else { format!("\n{warning}") }
            ),
            "diff": edit_diff.diff,
            "additions": edit_diff.additions,
            "deletions": edit_diff.deletions,
            "first_changed_line": edit_diff.first_changed_line,
            "binary": edit_diff.binary,
        });
        if !preflight.notices.is_empty() {
            payload["workspace_notice"] = Value::String(warning);
            payload["conflicts"] = serde_json::to_value(&preflight.notices)
                .unwrap_or_else(|_| Value::Array(Vec::new()));
        }
        Ok(payload)
    }
}

/// Report a precise file change through the CheckpointSession.
pub(crate) fn notify_precise(
    ctx: &ToolExecutionContext,
    path: &Path,
    op: wf_types::effect::FileOperation,
) {
    if let Some(cp) = ctx.checkpoint_session.as_ref() {
        let mut mutation = wf_types::effect::FileMutation::new(path.to_path_buf(), op)
            .with_execution(ctx.execution_id.clone());
        // Single disk read: capture bytes once and forward them so checkpoint
        // does not re-read the same file. Deleted files have no content.
        if !matches!(mutation.operation, wf_types::effect::FileOperation::Deleted) {
            if let Ok(bytes) = std::fs::read(path) {
                let hash = wf_checkpoint::sha256_hex(&bytes);
                mutation = mutation.with_content(bytes, hash);
            }
        }
        let stats = cp.record_file_mutation(&ctx.execution_id, mutation);
        if !stats.out_of_scope.is_empty() || !stats.failed.is_empty() {
            tracing::warn!(
                execution = %ctx.execution_id,
                path = %path.display(),
                out_of_scope = ?stats.out_of_scope,
                failed = ?stats.failed,
                "precise checkpoint apply incomplete"
            );
        }
    }
}

/// Render the "nearest line" pointer for a stale anchor, if the anchor's
/// first meaningful line still exists somewhere in the file.
fn nearest_hint(content: &str, old_text: &str) -> String {
    match nearest_line(content, old_text) {
        Some((line, text)) => format!(" (nearest line {line}: `{}`)", clip_inline(&text, 80)),
        None => String::new(),
    }
}

fn clip_inline(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

/// One failure listing every unusable replacement, each with the line the
/// anchor still lives on when it moved.
fn aggregate_edit_error(
    path: &Path,
    content: &str,
    pending: &[EditPair],
    errors: &[EditApplyError],
) -> ToolError {
    let mut lines: Vec<String> = Vec::with_capacity(errors.len());
    for error in errors {
        let index = error.index();
        let hint = match error {
            EditApplyError::NotFound { .. } => pending
                .get(index)
                .map(|pair| nearest_hint(content, &pair.old_text))
                .unwrap_or_default(),
            _ => String::new(),
        };
        lines.push(format!("edits[{index}]: {}{hint}", error.describe()));
    }
    ToolError::ExecutionError(tag_detail(
        "patch_failed",
        format!(
            "{} of {} edits could not be applied in '{}'. Fix the listed entries and re-run the call.\n{}",
            errors.len(),
            pending.len(),
            path.display(),
            lines.join("\n")
        ),
    ))
}
