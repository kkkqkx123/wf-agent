//! Tool-side integration with the workspace collaboration coordinator:
//! pre-write conflict checks, observation ledger updates and command resource
//! locks.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use serde_json::Value;
use wf_checkpoint::{
    LockFinish, PreflightOutcome, ResourceLockGuard, ResourceLockRequest, WorkspaceCoordinator,
    WorkspaceLockError,
};
use wf_types::workspace_collaboration::{FileConflictMode, WorkspaceChangeSummary};

use crate::error::{tag_detail, ToolError, ToolResult};
use crate::executor::trait_def::ToolExecutionContext;

pub(crate) const FILE_CONFLICT_TAG: &str = "file_conflict";
pub(crate) const RESOURCE_BUSY_TAG: &str = "resource_busy";
pub(crate) const RESOURCE_UNAVAILABLE_TAG: &str = "resource_lock_unavailable";

/// Resolve the coordinator for this execution: explicit injection wins,
/// otherwise a process-wide coordinator registered for the checkpoint
/// session's workspace root is used.
pub(crate) fn resolve_coordinator(ctx: &ToolExecutionContext) -> Option<WorkspaceCoordinator> {
    if let Some(coordinator) = ctx.workspace_coordinator.as_ref() {
        return Some(coordinator.clone());
    }
    if let Some(root) = ctx
        .checkpoint_session
        .as_ref()
        .and_then(|session| session.workspace_root())
    {
        if let Some(coordinator) = WorkspaceCoordinator::lookup(root) {
            return Some(coordinator);
        }
    }
    let workdir = ctx
        .file_scope
        .as_ref()
        .and_then(|scope| scope.workdir.as_deref())?;
    WorkspaceCoordinator::lookup_for_path(workdir)
}

/// Resolve or register the owning workspace session for this execution.
pub(crate) fn ensure_workspace_session(
    ctx: &ToolExecutionContext,
    coordinator: &WorkspaceCoordinator,
) -> String {
    let execution_id = ctx.execution_id.to_string();
    if let Some(owner) = coordinator.resolve_session(&execution_id) {
        return owner;
    }
    let parent = ctx
        .parent_link
        .as_ref()
        .map(|link| link.execution_id.to_string())
        .filter(|parent| parent != &execution_id);
    coordinator
        .register_execution_fallback(&execution_id, parent.as_deref())
        .unwrap_or(execution_id)
}

/// Record a full-content read by this execution.
pub(crate) fn record_read(ctx: &ToolExecutionContext, path: &Path, content: &[u8]) {
    let Some(coordinator) = resolve_coordinator(ctx) else {
        return;
    };
    let execution_id = ctx.execution_id.to_string();
    let _ = ensure_workspace_session(ctx, &coordinator);
    coordinator.record_read(&execution_id, path, content);
}

/// Record a successful write by this execution.
pub(crate) fn record_write(ctx: &ToolExecutionContext, path: &Path, hash: &str, tool: &str) {
    let Some(coordinator) = resolve_coordinator(ctx) else {
        return;
    };
    let execution_id = ctx.execution_id.to_string();
    let _ = ensure_workspace_session(ctx, &coordinator);
    coordinator.record_write(&execution_id, path, hash, tool);
}

/// Whether the caller explicitly acknowledged overwriting a conflict.
pub(crate) fn force_requested(parameters: &Value) -> bool {
    parameters
        .get("force")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Run the pre-write conflict check. In `require_ack` mode a conflict or an
/// unverifiable baseline rejects the write with a structured error tagged
/// `file_conflict`; in `notify` mode the outcome is returned for the caller
/// to surface as a warning.
pub(crate) fn preflight_write(
    ctx: &ToolExecutionContext,
    path: &Path,
    current_hash: Option<&str>,
    tool: &str,
    force: bool,
) -> ToolResult<PreflightOutcome> {
    let Some(coordinator) = resolve_coordinator(ctx) else {
        return Ok(PreflightOutcome {
            mode: FileConflictMode::Off,
            ..Default::default()
        });
    };
    let execution_id = ctx.execution_id.to_string();
    let _ = ensure_workspace_session(ctx, &coordinator);
    let mode_override = policy_conflict_mode_override(ctx, path);
    let outcome = coordinator.preflight_write_with_baseline(
        &execution_id,
        path,
        current_hash,
        tool,
        mode_override,
        force,
        ctx.workspace_baseline.as_ref(),
    );
    if outcome.requires_ack {
        if outcome.verification_failed {
            return Err(ToolError::ExecutionError(tag_detail(
                FILE_CONFLICT_TAG,
                format!(
                    "write blocked: could not verify the current state of '{}' in require_ack mode. Re-read the file and retry.",
                    path.display()
                ),
            )));
        }
        let conflicts = serde_json::to_string(&outcome.notices).unwrap_or_default();
        return Err(ToolError::ExecutionError(tag_detail(
            FILE_CONFLICT_TAG,
            format!(
                "write blocked: '{}' changed after your observation. Re-read the file and retry, or pass force=true to acknowledge and overwrite. Conflicts: {}",
                path.display(),
                conflicts
            ),
        )));
    }
    if outcome.verification_failed {
        tracing::warn!(
            execution = %ctx.execution_id,
            path = %path.display(),
            "workspace conflict preflight could not verify current file state; continuing without notices"
        );
    }
    Ok(outcome)
}

/// Pick the directory-policy conflict mode override matching `path`. The
/// longest matching prefix wins; no match keeps the workspace default.
fn policy_conflict_mode_override(
    ctx: &ToolExecutionContext,
    path: &Path,
) -> Option<wf_types::workspace_collaboration::FileConflictMode> {
    let scope = ctx.file_scope.inner.as_ref()?;
    let overrides = &scope.conflict_mode_overrides;
    if overrides.is_empty() {
        return None;
    }
    let candidate = if path.is_absolute() {
        path.to_string_lossy().to_string()
    } else if let Some(workdir) = scope.workdir.as_deref() {
        format!(
            "{}/{}",
            workdir.trim_end_matches('/'),
            path.to_string_lossy()
        )
    } else {
        path.to_string_lossy().to_string()
    };
    overrides
        .iter()
        .filter(|entry| {
            wf_types::config::file_scope::scope_path_contains(&entry.prefix, &candidate)
        })
        .max_by_key(|entry| entry.prefix.len())
        .map(|entry| entry.mode)
}

/// Model-visible warning text for a notify-mode outcome.
pub(crate) fn warning_text(outcome: &PreflightOutcome) -> String {
    outcome.warning_text()
}

/// Map a shell command to configured resource names using the shared shell
/// chain parser. Dynamic-expansion segments are skipped because their
/// executable cannot be determined statically.
fn resources_for_command(
    config: &wf_types::workspace_collaboration::WorkspaceCollaborationConfig,
    command: &str,
) -> Vec<String> {
    if !config.auto_lock_commands {
        return Vec::new();
    }
    let mut resources = Vec::new();
    for line in command.lines() {
        for segment in wf_sandbox::parse_command_chain(line) {
            if segment_has_dynamic_expansion(&segment) {
                continue;
            }
            let tokens = wf_sandbox::tokenize_command(&segment);
            let first_command = tokens
                .iter()
                .position(|token| !token.contains('=') || token.starts_with('-'))
                .unwrap_or(tokens.len());
            let tokens: Vec<String> = tokens.into_iter().skip(first_command).collect();
            let Some((executable, args)) = tokens.split_first() else {
                continue;
            };
            for resource in config.resources_for_segment(executable, args) {
                if !resources.contains(&resource) {
                    resources.push(resource);
                }
            }
        }
    }
    resources
}

fn segment_has_dynamic_expansion(segment: &str) -> bool {
    segment.contains("$(")
        || segment.contains('`')
        || segment.contains("${")
        || segment.contains("<(")
        || segment.contains(">(")
        || (!segment.contains('\'')
            && segment
                .split_whitespace()
                .any(|token| token.starts_with('$') || token.starts_with('~')))
}

/// Explicit resources and wait options supplied to a shell tool.
struct ShellLockParams {
    explicit: Option<Vec<String>>,
    timeout_ms: Option<u64>,
}

fn parse_shell_lock_params(parameters: &Value) -> ShellLockParams {
    let explicit = parameters
        .get("lock_resources")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str())
                .map(|item| item.trim().to_string())
                .filter(|item| !item.is_empty())
                .collect::<Vec<_>>()
        });
    let timeout_ms = parameters
        .get("lock_wait_timeout_ms")
        .and_then(Value::as_u64);
    ShellLockParams {
        explicit,
        timeout_ms,
    }
}

fn resolve_resources(
    coordinator: &WorkspaceCoordinator,
    command: &str,
    parameters: &Value,
) -> (Vec<String>, Option<u64>) {
    let parsed = parse_shell_lock_params(parameters);
    let config = coordinator.config();
    let mut resources = match parsed.explicit {
        Some(explicit) => explicit,
        None => resources_for_command(&config, command),
    };
    resources.sort();
    resources.dedup();
    let timeout_ms = parsed.timeout_ms.unwrap_or(config.lock_default_timeout_ms);
    (resources, Some(timeout_ms))
}

fn has_explicit_resources(parameters: &Value) -> bool {
    parameters
        .get("lock_resources")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items
                .iter()
                .any(|item| item.as_str().is_some_and(|s| !s.trim().is_empty()))
        })
}

fn lock_error_to_tool_error(error: WorkspaceLockError) -> ToolError {
    match error {
        WorkspaceLockError::Busy {
            resources,
            waited_ms,
            holders,
        } => {
            let holder_text = holders
                .iter()
                .map(|holder| {
                    format!(
                        "{} (session {}, execution {}, since {})",
                        holder.resource, holder.session_id, holder.execution_id, holder.acquired_at
                    )
                })
                .collect::<Vec<_>>()
                .join("; ");
            let payload = serde_json::json!({
                "code": RESOURCE_BUSY_TAG,
                "resources": resources,
                "waited_ms": waited_ms,
                "holders": holders,
            });
            ToolError::ExecutionError(tag_detail(
                RESOURCE_BUSY_TAG,
                format!(
                    "resource busy after waiting {waited_ms} ms: {}. Held by: {}. Details: {}",
                    resources.join(", "),
                    if holder_text.is_empty() {
                        "another execution".to_string()
                    } else {
                        holder_text
                    },
                    payload
                ),
            ))
        }
        WorkspaceLockError::Unavailable(reason) => ToolError::ExecutionError(tag_detail(
            RESOURCE_UNAVAILABLE_TAG,
            format!("resource lock unavailable: {reason}"),
        )),
        WorkspaceLockError::Cancelled { resources } => ToolError::Cancelled {
            tool_id: format!("resource_lock:{}", resources.join(",")),
        },
        WorkspaceLockError::EmptyRequest => ToolError::ValidationFailed(
            "no lock resources requested; omit lock_resources or list at least one resource"
                .to_string(),
        ),
    }
}

fn missing_coordinator_error() -> ToolError {
    ToolError::ExecutionError(tag_detail(
        RESOURCE_UNAVAILABLE_TAG,
        "declared lock_resources require an active workspace coordinator; refusing to run without the requested lock".to_string(),
    ))
}

fn disabled_coordinator_error() -> ToolError {
    ToolError::ExecutionError(tag_detail(
        RESOURCE_UNAVAILABLE_TAG,
        "workspace collaboration is disabled; refusing to run a command with explicit lock_resources".to_string(),
    ))
}

/// Acquire resource locks for a foreground async command. Returns `None` when
/// no resource applies.
pub(crate) async fn acquire_command_locks(
    ctx: &ToolExecutionContext,
    parameters: &Value,
    command: &str,
) -> ToolResult<Option<ResourceLockGuard>> {
    let Some(coordinator) = resolve_coordinator(ctx) else {
        if has_explicit_resources(parameters) {
            return Err(missing_coordinator_error());
        }
        return Ok(None);
    };
    if !coordinator.config().enabled {
        if has_explicit_resources(parameters) {
            return Err(disabled_coordinator_error());
        }
        return Ok(None);
    }
    let (resources, timeout_ms) = resolve_resources(&coordinator, command, parameters);
    if resources.is_empty() {
        return Ok(None);
    }
    let session_id = ensure_workspace_session(ctx, &coordinator);
    let request = ResourceLockRequest::new(
        ctx.execution_id.to_string(),
        session_id,
        resources,
        command.to_string(),
        timeout_ms.unwrap_or(coordinator.config().lock_default_timeout_ms),
    )
    .with_lock_owner(ctx.lock_owner_id.clone())
    .with_cancellation(ctx.cancellation.clone());
    coordinator
        .acquire_resources(request)
        .await
        .map(Some)
        .map_err(lock_error_to_tool_error)
}

/// Blocking acquisition used by synchronous stateful shell tools.
pub(crate) fn acquire_command_locks_blocking(
    ctx: &ToolExecutionContext,
    parameters: &Value,
    command: &str,
) -> ToolResult<Option<ResourceLockGuard>> {
    let Some(coordinator) = resolve_coordinator(ctx) else {
        if has_explicit_resources(parameters) {
            return Err(missing_coordinator_error());
        }
        return Ok(None);
    };
    if !coordinator.config().enabled {
        if has_explicit_resources(parameters) {
            return Err(disabled_coordinator_error());
        }
        return Ok(None);
    }
    let (resources, timeout_ms) = resolve_resources(&coordinator, command, parameters);
    if resources.is_empty() {
        return Ok(None);
    }
    let session_id = ensure_workspace_session(ctx, &coordinator);
    let request = ResourceLockRequest::new(
        ctx.execution_id.to_string(),
        session_id,
        resources,
        command.to_string(),
        timeout_ms.unwrap_or(coordinator.config().lock_default_timeout_ms),
    )
    .with_lock_owner(ctx.lock_owner_id.clone())
    .with_cancellation(ctx.cancellation.clone());
    coordinator
        .acquire_resources_blocking(request)
        .map(Some)
        .map_err(lock_error_to_tool_error)
}

/// Format the freshness notice returned when files changed while a command
/// held its resource lock.
pub(crate) fn lock_finish_notice(finish: &LockFinish) -> String {
    if finish.stale_changes.is_empty() {
        return String::new();
    }
    let shown = finish
        .stale_changes
        .iter()
        .take(5)
        .map(|change| format!("{} ({})", change.path, change.source))
        .collect::<Vec<_>>()
        .join(", ");
    let extra = finish.stale_changes.len().saturating_sub(5);
    let suffix = if extra > 0 {
        format!(" and {extra} more")
    } else {
        String::new()
    };
    format!(
        "Workspace notice: {} file(s) changed while command held lock on '{}'; build/check results may be stale. Changes: {}{}",
        finish.stale_changes.len(),
        finish.resources.join(", "),
        shown,
        suffix
    )
}

/// Convert a finished lock's stale changes to the machine-readable field.
pub(crate) fn stale_changes_json(changes: &[WorkspaceChangeSummary]) -> Value {
    serde_json::to_value(changes).unwrap_or_else(|_| Value::Array(Vec::new()))
}

fn background_locks() -> &'static Mutex<HashMap<String, Vec<ResourceLockGuard>>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Vec<ResourceLockGuard>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Transfer a foreground lock guard to a background shell session; it is
/// released when the background command exits or is killed.
pub(crate) fn transfer_background_lock(session_id: &str, guard: ResourceLockGuard) {
    let mut locks = background_locks()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    locks.entry(session_id.to_string()).or_default().push(guard);
}

/// Release locks held by a background shell session.
pub(crate) fn release_background_lock(session_id: &str) {
    let guards = {
        let mut locks = background_locks()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        locks.remove(session_id)
    };
    if let Some(guards) = guards {
        for guard in guards {
            let _ = guard.finish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::workspace_collaboration::WorkspaceCollaborationConfig;

    #[test]
    fn command_resource_mapping_uses_shared_shell_parser() {
        let config = WorkspaceCollaborationConfig::default();
        assert_eq!(
            resources_for_command(&config, "cargo build --release"),
            vec!["rust.build".to_string()]
        );
        assert_eq!(
            resources_for_command(&config, "cargo test && tsc --noEmit"),
            vec!["test".to_string(), "node.typecheck".to_string()]
        );
        assert!(resources_for_command(&config, "echo hi").is_empty());
        assert!(resources_for_command(&config, "$BUILD_TOOL build").is_empty());
        let disabled = WorkspaceCollaborationConfig {
            auto_lock_commands: false,
            ..Default::default()
        };
        assert!(resources_for_command(&disabled, "cargo build").is_empty());
    }

    #[test]
    fn background_lock_stays_held_until_release() {
        let dir = tempfile::tempdir().unwrap();
        let coordinator =
            WorkspaceCoordinator::isolated(dir.path(), WorkspaceCollaborationConfig::default());
        let guard = coordinator
            .acquire_resources_blocking(ResourceLockRequest::new(
                "bg-exec",
                "bg-session",
                vec!["node.build".to_string()],
                "npm run build",
                100,
            ))
            .unwrap();
        transfer_background_lock("bg-session-1", guard);
        assert!(coordinator.lock_status("node.build").is_some());
        release_background_lock("bg-session-1");
        assert!(coordinator.lock_status("node.build").is_none());
    }
}
