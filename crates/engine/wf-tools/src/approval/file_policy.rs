//! File-path based approval policy: permission checks and path extraction.
//!
//! All functions here are pure (no IO, no coordinator state) so they can be
//! tested independently of the approval loop.

use wf_types::tool::file_permission::{
    is_operation_allowed, FileOperationType, FilePermissionLevel, FilePermissionSettings,
};
use wf_types::tool::ToolRiskLevel;

pub fn check_file_permission(
    file_path: &str,
    operation: &FileOperationType,
    settings: &FilePermissionSettings,
) -> bool {
    is_operation_allowed(&file_permission_level(file_path, settings), operation)
}

/// The permission level governing one path: the first matching rule, or
/// the configured default (`Write` when unset).
pub(super) fn file_permission_level(
    file_path: &str,
    settings: &FilePermissionSettings,
) -> FilePermissionLevel {
    let normalized = normalize_file_path(file_path);

    for rule in &settings.rules {
        let opts = globset::GlobBuilder::new(&rule.pattern)
            .case_insensitive(true)
            .literal_separator(true)
            .build();

        if let Ok(glob) = opts {
            if glob.compile_matcher().is_match(&normalized) {
                return rule.permission.clone();
            }
        }
    }

    settings
        .default_permission
        .clone()
        .unwrap_or(FilePermissionLevel::Write)
}

pub(super) fn normalize_file_path(path: &str) -> String {
    let trimmed = path.replace('\\', "/");
    let trimmed = trimmed.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.len() > wf_types::config::file_scope::MAX_SCOPE_PATH_LEN
    {
        return String::new();
    }
    if let Some(stripped) = trimmed.strip_prefix("file://") {
        if stripped.starts_with('/') {
            return wf_types::config::file_scope::normalize_scope_path(stripped);
        }
        return wf_types::config::file_scope::normalize_scope_path(&format!("/{stripped}"));
    }
    wf_types::config::file_scope::normalize_scope_path(trimmed)
}

fn push_normalized(paths: &mut Vec<String>, raw: &str) {
    let normalized = normalize_file_path(raw);
    if !normalized.is_empty() && !paths.contains(&normalized) {
        paths.push(normalized);
    }
}

fn extract_direct_paths(params: &serde_json::Value, paths: &mut Vec<String>) {
    for key in [
        "path",
        "file_path",
        "file",
        "filename",
        "cwd",
        "working_dir",
        "workdir",
        "directory",
        "uri",
    ] {
        if let Some(p) = params.get(key).and_then(|v| v.as_str()) {
            push_normalized(paths, p);
        }
    }
}

/// Shell command paths split by read and write intent. Pure string
/// analysis over the same chain splitter and lexer the execution scope
/// gate uses, so approval sees the same candidate set the scope gate
/// enforces.
pub(super) fn extract_shell_file_paths(command: &str) -> (Vec<String>, Vec<String>) {
    let mut reads = Vec::new();
    let mut writes = Vec::new();
    for chain in wf_sandbox::parse_command_chain(command) {
        let tokens = wf_sandbox::strategy::shell::vfs_paths::tokenize_command(&chain);
        let (chain_reads, chain_writes) = wf_sandbox::extract_file_paths(&tokens);
        for raw in chain_reads {
            let normalized = normalize_file_path(&raw);
            if !normalized.is_empty() && !reads.contains(&normalized) {
                reads.push(normalized);
            }
        }
        for raw in chain_writes {
            let normalized = normalize_file_path(&raw);
            if !normalized.is_empty() && !writes.contains(&normalized) {
                writes.push(normalized);
            }
        }
    }
    (reads, writes)
}

pub(super) fn extract_file_paths(params: &serde_json::Value) -> Vec<String> {
    let mut paths = Vec::new();
    extract_direct_paths(params, &mut paths);
    if let Some(nested) = params.get("arguments").and_then(|v| v.as_object()) {
        for key in [
            "path",
            "file_path",
            "file",
            "filename",
            "cwd",
            "working_dir",
            "workdir",
            "directory",
            "uri",
        ] {
            if let Some(p) = nested.get(key).and_then(|v| v.as_str()) {
                push_normalized(&mut paths, p);
            }
        }
    }
    if let Some(command) = params.get("command").and_then(|v| v.as_str()) {
        let (reads, writes) = extract_shell_file_paths(command);
        for raw in reads.into_iter().chain(writes) {
            if !paths.contains(&raw) {
                paths.push(raw);
            }
        }
    }
    if let Some(patch) = params.get("patch").and_then(|v| v.as_str()) {
        paths.extend(extract_patch_paths(patch));
    }
    if let Some(diff) = params.get("diff").and_then(|v| v.as_str()) {
        paths.extend(extract_patch_paths(diff));
    }
    paths
}

pub(super) fn extract_patch_paths(patch: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in patch.lines() {
        let line = line.trim();
        for marker in [
            "*** Add File: ",
            "*** Update File: ",
            "*** Delete File: ",
            "*** Move to: ",
        ] {
            if let Some(rest) = line.strip_prefix(marker) {
                let path = normalize_file_path(rest.trim());
                if !path.is_empty() {
                    paths.push(path);
                }
                break;
            }
        }
    }
    paths
}

pub(super) fn extract_file_operation(
    tool_name: &str,
    risk_level: Option<ToolRiskLevel>,
    params: &serde_json::Value,
) -> Result<FileOperationType, ()> {
    match risk_level {
        Some(ToolRiskLevel::ReadOnly) => return Ok(FileOperationType::Read),
        Some(ToolRiskLevel::Write) => return Ok(FileOperationType::Write),
        _ => {}
    }
    match tool_name {
        "read_file" => Ok(FileOperationType::Read),
        "write_file" | "edit_file" | "apply_diff" | "apply_patch" => Ok(FileOperationType::Write),
        _ => {
            if params.get("patch").or_else(|| params.get("diff")).is_some() {
                return Ok(FileOperationType::Write);
            }
            Err(())
        }
    }
}
