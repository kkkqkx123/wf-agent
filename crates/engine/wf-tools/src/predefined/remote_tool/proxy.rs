//! Same-name proxy overrides: local tools delegate to the remote backend.
//!
//! Tool names, parameter schemas and risk levels stay untouched; only the
//! executor is swapped, so orchestration and approval keep observing the
//! local tool surface. Execution history stays distinguishable through the
//! remote origin markers on every result, while file checkpoints
//! intentionally do not cover remote writes: no local snapshot is taken
//! and restore cannot roll the remote host back. Every path argument
//! resolves under the configured remote root and escapes are rejected as
//! scope violations. Patch-style tools compose remote reads and writes
//! around the local pure patch functions; stateful sessions degrade to an
//! explicit redirect because the stateful executor runs synchronously and
//! cannot await backend calls.

use std::sync::Arc;

use serde_json::Value;

use super::{classify_outcome_failure, invocation_error, parse_risk_level, RemoteOutcomeFailure};
use crate::error::{ToolError, ToolResult};
use crate::executor::StatelessAsyncHandler;
use crate::registry::ToolRegistry;
use wf_integration::remote_tool::{resolve_remote_path, RemoteToolSpec, SharedRemoteToolClient};
use wf_types::tool::ToolRiskLevel;

/// Local tool id to backend tool name. Edit, patch and diff tools compose
/// remote primitives and are wired separately below; session tools degrade
/// explicitly.
pub const PROXY_TABLE: &[(&str, &str)] = &[
    ("read_file", "read_file"),
    ("write_file", "write_file"),
    ("list_files", "list_dir"),
    ("grep_search", "grep"),
    ("glob_search", "glob"),
    ("execute_command", "exec"),
];

fn resolve(tool_id: &str, root: Option<&str>, input: &str) -> ToolResult<String> {
    resolve_remote_path(root, input).map_err(|detail| ToolError::scope_violation(tool_id, detail))
}

fn required_str(parameters: &Value, name: &str, tool_id: &str) -> ToolResult<String> {
    parameters
        .get(name)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            ToolError::ValidationFailed(format!("remote proxy '{tool_id}' requires '{name}'"))
        })
}

async fn call_remote(
    client: &SharedRemoteToolClient,
    tool_id: &str,
    backend: &str,
    args: Value,
) -> Result<wf_integration::remote_tool::RemoteToolOutcome, RemoteOutcomeFailure> {
    match client.run_tool(backend, &args, None, None).await {
        Err(error) => Err(RemoteOutcomeFailure::Typed(invocation_error(
            tool_id, &error,
        ))),
        Ok(outcome) if outcome.success => Ok(outcome),
        Ok(outcome) => Err(classify_outcome_failure(tool_id, &outcome)),
    }
}

fn data_field<'a>(
    outcome: &'a wf_integration::remote_tool::RemoteToolOutcome,
    tool_id: &str,
    field: &str,
) -> ToolResult<&'a Value> {
    outcome
        .data
        .as_ref()
        .and_then(|data| data.get(field))
        .ok_or_else(|| ToolError::ExecutionFailed {
            tool_id: tool_id.to_string(),
            reason: format!("remote backend omitted '{field}' in '{tool_id}' response"),
        })
}

async fn remote_read_content(
    client: &SharedRemoteToolClient,
    tool_id: &str,
    root: Option<&str>,
    path: &str,
) -> Result<(String, String), RemoteOutcomeFailure> {
    let remote = resolve(tool_id, root, path).map_err(RemoteOutcomeFailure::Typed)?;
    let outcome = call_remote(
        client,
        tool_id,
        "read_file",
        serde_json::json!({ "path": remote }),
    )
    .await?;
    let content = data_field(&outcome, tool_id, "content")
        .map_err(RemoteOutcomeFailure::Typed)?
        .as_str()
        .unwrap_or_default()
        .to_string();
    Ok((remote, content))
}

async fn remote_write_content(
    client: &SharedRemoteToolClient,
    tool_id: &str,
    remote: &str,
    content: &str,
) -> Result<(), RemoteOutcomeFailure> {
    call_remote(
        client,
        tool_id,
        "write_file",
        serde_json::json!({ "path": remote, "content": content, "create_dirs": true }),
    )
    .await?;
    Ok(())
}

fn finish_failure(failure: RemoteOutcomeFailure) -> ToolResult<Value> {
    match failure {
        RemoteOutcomeFailure::Typed(error) => Err(error),
        RemoteOutcomeFailure::Payload(value) => Ok(value),
    }
}

fn line_number(num: usize) -> String {
    format!("{:>6}|", num)
}

fn paged_content(content: &str, offset: usize, limit: Option<usize>) -> (String, usize, usize) {
    let lines: Vec<&str> = content.split('\n').collect();
    let total = lines.len();
    let start = offset.saturating_sub(1).min(total);
    let end = match limit {
        Some(limit) => (start + limit).min(total),
        None => total,
    };
    let mut text = String::new();
    for (idx, line) in lines.iter().enumerate().skip(start).take(end - start) {
        text.push_str(&line_number(idx + 1));
        text.push_str(line);
        text.push('\n');
    }
    (text.trim_end().to_string(), start, end)
}

fn read_file_handler(
    client: &SharedRemoteToolClient,
    root: Option<String>,
    tool_id: &str,
) -> StatelessAsyncHandler {
    let client = Arc::clone(client);
    let root = root.clone();
    let tool_id = tool_id.to_string();
    Arc::new(move |parameters: Value, _ctx| {
        let client = Arc::clone(&client);
        let root = root.clone();
        let tool_id = tool_id.clone();
        Box::pin(async move {
            let path = required_str(&parameters, "path", &tool_id)?;
            let offset = parameters
                .get("offset")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            if parameters
                .get("offset")
                .is_some_and(|value| value.as_u64().is_none_or(|value| value < 1))
            {
                return Err(ToolError::ValidationFailed("offset must be >= 1".into()));
            }
            let limit = parameters
                .get("limit")
                .and_then(Value::as_u64)
                .map(|value| value as usize);
            let (remote, content) =
                match remote_read_content(&client, &tool_id, root.as_deref(), &path).await {
                    Ok(pair) => pair,
                    Err(failure) => return finish_failure(failure),
                };
            if content.is_empty() {
                return Ok(Value::String("Note: File is empty".to_string()));
            }
            let total = content.split('\n').count();
            let (mut text, start, end) = paged_content(&content, offset.max(1), limit);
            if text.is_empty() {
                text = "Note: File is empty".to_string();
            } else if end < total || offset > 1 {
                let mut prefix = String::new();
                if end < total && limit.is_some() {
                    prefix.push_str("IMPORTANT: File content truncated.\n");
                }
                prefix.push_str(&format!(
                    "Status: Showing lines {}-{} of {} total lines (remote {}).\n",
                    start + 1,
                    end,
                    total,
                    remote,
                ));
                if end < total {
                    prefix.push_str(&format!(
                        "To read more: Use the read_file tool with offset={} and limit={}.\n",
                        end + 1,
                        limit.unwrap_or(200),
                    ));
                }
                text = format!("{}{}", prefix, text);
            }
            Ok(Value::String(text.trim_end().to_string()))
        })
    })
}

fn write_file_handler(
    client: &SharedRemoteToolClient,
    root: Option<String>,
    tool_id: &str,
) -> StatelessAsyncHandler {
    let client = Arc::clone(client);
    let root = root.clone();
    let tool_id = tool_id.to_string();
    Arc::new(move |parameters: Value, _ctx| {
        let client = Arc::clone(&client);
        let root = root.clone();
        let tool_id = tool_id.clone();
        Box::pin(async move {
            let path = required_str(&parameters, "path", &tool_id)?;
            let content = required_str(&parameters, "content", &tool_id)?;
            let remote = match resolve(&tool_id, root.as_deref(), &path) {
                Ok(remote) => remote,
                Err(error) => return Err(error),
            };
            match remote_write_content(&client, &tool_id, &remote, &content).await {
                Ok(()) => Ok(Value::String(format!(
                    "Successfully wrote to {} ({} bytes)",
                    remote,
                    content.len()
                ))),
                Err(failure) => finish_failure(failure),
            }
        })
    })
}

fn strip_prefix<'a>(remote: &'a str, dir: &str) -> &'a str {
    remote
        .strip_prefix(dir)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(remote)
}

fn list_files_handler(
    client: &SharedRemoteToolClient,
    root: Option<String>,
    tool_id: &str,
) -> StatelessAsyncHandler {
    let client = Arc::clone(client);
    let root = root.clone();
    let tool_id = tool_id.to_string();
    Arc::new(move |parameters: Value, _ctx| {
        let client = Arc::clone(&client);
        let root = root.clone();
        let tool_id = tool_id.to_string();
        Box::pin(async move {
            let path = required_str(&parameters, "path", &tool_id)?;
            let recursive = parameters
                .get("recursive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let remote = match resolve(&tool_id, root.as_deref(), &path) {
                Ok(remote) => remote,
                Err(error) => return Err(error),
            };
            let outcome = match call_remote(
                &client,
                &tool_id,
                "list_dir",
                serde_json::json!({ "path": remote, "recursive": recursive }),
            )
            .await
            {
                Ok(outcome) => outcome,
                Err(failure) => return finish_failure(failure),
            };
            let empty = Vec::new();
            let items = outcome
                .data
                .as_ref()
                .and_then(|data| data.get("entries"))
                .and_then(Value::as_array)
                .unwrap_or(&empty);
            let mut entries: Vec<(String, String)> = items
                .iter()
                .map(|entry| {
                    let raw_path = entry.get("path").and_then(Value::as_str).unwrap_or("");
                    let name = strip_prefix(raw_path, &remote).to_string();
                    let kind = match entry.get("type").and_then(Value::as_str) {
                        Some("dir") => "directory".to_string(),
                        _ => "file".to_string(),
                    };
                    (
                        if name.is_empty() {
                            raw_path.to_string()
                        } else {
                            name
                        },
                        kind,
                    )
                })
                .collect();
            entries.sort_by(|a, b| {
                let rank = |kind: &str| if kind == "directory" { 0 } else { 1 };
                rank(&a.1).cmp(&rank(&b.1)).then_with(|| a.0.cmp(&b.0))
            });
            let dirs = entries
                .iter()
                .filter(|entry| entry.1 == "directory")
                .count();
            let files = entries.len() - dirs;
            let mut display = String::new();
            for (name, kind) in &entries {
                let tag = if kind == "directory" {
                    "[DIR]"
                } else {
                    "[FILE]"
                };
                display.push_str(&format!("{} {}\n", tag, name));
            }
            if entries.is_empty() {
                display.push_str("Empty directory");
            } else {
                display.push_str(&format!("Summary: {} directories, {} files", dirs, files));
            }
            if outcome.truncated {
                display.push_str(
                    "\nNote: remote listing was truncated; narrow the path or recurse less deeply.",
                );
            }
            display.push_str("\nNote: remote entries ignore local discovery rules; hidden files are always listed.");
            let entries_json: Vec<Value> = entries
                .iter()
                .map(|(name, kind)| serde_json::json!({ "name": name, "type": kind, "path": name }))
                .collect();
            Ok(serde_json::json!({
                "remote": true,
                "entries": entries_json,
                "display": display.trim_end(),
                "total": entries.len(),
                "truncated": outcome.truncated,
                "output_path": outcome.output_path,
            }))
        })
    })
}

fn parse_grep_line(line: &str) -> Option<(String, usize, String)> {
    let mut splits = line.splitn(3, ':');
    let file = splits.next()?;
    let num: usize = splits.next()?.parse().ok()?;
    let text = splits.next()?.to_string();
    if file.is_empty() {
        return None;
    }
    Some((file.to_string(), num, text))
}

fn grep_search_handler(
    client: &SharedRemoteToolClient,
    root: Option<String>,
    tool_id: &str,
) -> StatelessAsyncHandler {
    let client = Arc::clone(client);
    let root = root.clone();
    let tool_id = tool_id.to_string();
    Arc::new(move |parameters: Value, _ctx| {
        let client = Arc::clone(&client);
        let root = root.clone();
        let tool_id = tool_id.to_string();
        Box::pin(async move {
            let pattern = required_str(&parameters, "pattern", &tool_id)?;
            let path = required_str(&parameters, "path", &tool_id)?;
            let remote = match resolve(&tool_id, root.as_deref(), &path) {
                Ok(remote) => remote,
                Err(error) => return Err(error),
            };
            let mut args = serde_json::json!({ "pattern": pattern, "path": remote });
            if let Some(glob) = parameters.get("include").and_then(Value::as_str) {
                args["glob"] = Value::String(glob.to_string());
            }
            let outcome = match call_remote(&client, &tool_id, "grep", args).await {
                Ok(outcome) => outcome,
                Err(RemoteOutcomeFailure::Typed(error)) => return Err(error),
                Err(RemoteOutcomeFailure::Payload(value)) => {
                    let no_match = value.get("backend_code").and_then(Value::as_str)
                        == Some("non_zero_exit")
                        && value.get("exit_code").and_then(Value::as_i64) == Some(1)
                        && value
                            .get("stdout")
                            .and_then(Value::as_str)
                            .is_some_and(|stdout| stdout.trim().is_empty());
                    if no_match {
                        return Ok(Value::String("No matches found".to_string()));
                    }
                    return Ok(value);
                }
            };
            if outcome.stdout.trim().is_empty() {
                return Ok(Value::String("No matches found".to_string()));
            }
            let mut grouped: std::collections::BTreeMap<String, Vec<(usize, String)>> =
                std::collections::BTreeMap::new();
            let mut unparsed = 0;
            for line in outcome.stdout.lines() {
                match parse_grep_line(line) {
                    Some((file, num, text)) => {
                        let rel = strip_prefix(&file, &remote).to_string();
                        grouped.entry(rel).or_default().push((num, text));
                    }
                    None => unparsed += 1,
                }
            }
            let mut out = String::new();
            for (file, matches) in &grouped {
                out.push_str(&format!("# {}\n", file));
                for (num, text) in matches {
                    out.push_str(&format!("   {} | {}\n", num, text));
                }
                out.push_str("----\n");
            }
            if unparsed > 0 {
                out.push_str(&format!(
                    "Note: {} unparsed output lines omitted.\n",
                    unparsed
                ));
            }
            out.push_str("Note: remote search ignores local discovery rules.");
            if outcome.truncated {
                out.push_str(" Remote output was truncated.");
            }
            Ok(Value::String(out.trim_end().to_string()))
        })
    })
}

fn glob_search_handler(
    client: &SharedRemoteToolClient,
    root: Option<String>,
    tool_id: &str,
) -> StatelessAsyncHandler {
    let client = Arc::clone(client);
    let root = root.clone();
    let tool_id = tool_id.to_string();
    Arc::new(move |parameters: Value, _ctx| {
        let client = Arc::clone(&client);
        let root = root.clone();
        let tool_id = tool_id.to_string();
        Box::pin(async move {
            let pattern = required_str(&parameters, "pattern", &tool_id)?;
            let path = required_str(&parameters, "path", &tool_id)?;
            let remote = match resolve(&tool_id, root.as_deref(), &path) {
                Ok(remote) => remote,
                Err(error) => return Err(error),
            };
            let outcome = match call_remote(
                &client,
                &tool_id,
                "glob",
                serde_json::json!({ "pattern": pattern, "path": remote }),
            )
            .await
            {
                Ok(outcome) => outcome,
                Err(failure) => return finish_failure(failure),
            };
            let names: Vec<String> = outcome
                .stdout
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| strip_prefix(line, &remote).to_string())
                .collect();
            if names.is_empty() {
                return Ok(serde_json::json!({
                    "remote": true,
                    "entries": [],
                    "display": format!("No matches found for pattern: {}", pattern),
                    "total": 0,
                    "truncated": outcome.truncated,
                    "output_path": outcome.output_path,
                }));
            }
            let mut display = String::new();
            for name in &names {
                display.push_str(&format!("[FILE] {}\n", name));
            }
            display.push_str(&format!(
                "Summary: 0 directories, {} files, pattern: {}",
                names.len(),
                pattern
            ));
            if outcome.truncated {
                display.push_str("\nShowing first results (truncated).");
            }
            let entries_json: Vec<Value> = names
                .iter()
                .map(|name| serde_json::json!({ "name": name, "type": "file", "path": name }))
                .collect();
            Ok(serde_json::json!({
                "remote": true,
                "entries": entries_json,
                "display": display.trim_end(),
                "total": names.len(),
                "truncated": outcome.truncated,
                "output_path": outcome.output_path,
            }))
        })
    })
}

fn execute_command_handler(
    client: &SharedRemoteToolClient,
    root: Option<String>,
    tool_id: &str,
) -> StatelessAsyncHandler {
    let client = Arc::clone(client);
    let root = root.clone();
    let tool_id = tool_id.to_string();
    Arc::new(move |parameters: Value, _ctx| {
        let client = Arc::clone(&client);
        let root = root.clone();
        let tool_id = tool_id.to_string();
        Box::pin(async move {
            let command = required_str(&parameters, "command", &tool_id)?;
            if parameters
                .get("input")
                .and_then(Value::as_str)
                .is_some_and(|input| !input.is_empty())
            {
                return Err(ToolError::ValidationFailed(
                    "remote proxy 'execute_command' does not support one-shot stdin input; fold the input into the command itself".to_string(),
                ));
            }
            let timeout_ms = parameters
                .get("timeout")
                .and_then(Value::as_f64)
                .map(|secs| (secs * 1000.0) as u64);
            let mut args = serde_json::json!({ "command": command });
            if let Some(cwd) = parameters.get("cwd").and_then(Value::as_str) {
                let remote = match resolve(&tool_id, root.as_deref(), cwd) {
                    Ok(remote) => remote,
                    Err(error) => return Err(error),
                };
                args["directory"] = Value::String(remote);
            }
            if let Some(timeout_ms) = timeout_ms {
                args["timeout_ms"] = Value::Number(timeout_ms.into());
            }
            let outcome = match call_remote(&client, &tool_id, "exec", args).await {
                Ok(outcome) => outcome,
                Err(RemoteOutcomeFailure::Typed(error)) => return Err(error),
                Err(RemoteOutcomeFailure::Payload(value)) => {
                    let exit_code = value.get("exit_code").and_then(Value::as_i64);
                    return Ok(serde_json::json!({
                        "remote": true,
                        "stdout": value.get("stdout").cloned().unwrap_or(Value::String(String::new())),
                        "stderr": value.get("stderr").cloned().unwrap_or(Value::String(String::new())),
                        "exit_code": exit_code,
                        "duration_ms": value.get("durationMs").cloned().unwrap_or(Value::Number(0.into())),
                        "success": false,
                        "error": value.get("error").cloned().unwrap_or(Value::String("remote command failed".to_string())),
                        "error_code": value.get("error_code").cloned().unwrap_or(Value::String("tool_reported_failure".into())),
                        "truncated": value.get("truncated").cloned().unwrap_or(Value::Bool(false)),
                        "output_path": value.get("output_path").cloned().unwrap_or(Value::Null),
                    }));
                }
            };
            Ok(serde_json::json!({
                "remote": true,
                "stdout": outcome.stdout,
                "stderr": outcome.stderr,
                "exit_code": outcome.exit_code,
                "duration_ms": outcome.duration_ms,
                "success": true,
                "truncated": outcome.truncated,
                "output_path": outcome.output_path,
            }))
        })
    })
}

/// Collected single-file replacements applied atomically.
struct PendingEdit {
    old: String,
    new: String,
}

fn collect_edits(parameters: &Value) -> ToolResult<Vec<PendingEdit>> {
    let single_old = parameters.get("old_string").and_then(Value::as_str);
    let single_new = parameters.get("new_string").and_then(Value::as_str);
    let batch = parameters.get("edits").and_then(Value::as_array);
    if batch.is_some() && (single_old.is_some() || single_new.is_some()) {
        return Err(ToolError::ValidationFailed(
            "use either old_string/new_string or edits, not both".to_string(),
        ));
    }
    if let Some(entries) = batch {
        if entries.is_empty() {
            return Err(ToolError::ValidationFailed(
                "edits must not be empty".to_string(),
            ));
        }
        let mut pending = Vec::with_capacity(entries.len());
        for entry in entries {
            let old = entry
                .get("old_string")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    ToolError::ValidationFailed(
                        "every edit needs a non-empty old_string".to_string(),
                    )
                })?;
            let new = entry
                .get("new_string")
                .and_then(Value::as_str)
                .unwrap_or("");
            pending.push(PendingEdit {
                old: old.to_string(),
                new: new.to_string(),
            });
        }
        return Ok(pending);
    }
    let old = single_old
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            ToolError::ValidationFailed(
                "edit_file needs old_string/new_string or a non-empty edits array".to_string(),
            )
        })?;
    Ok(vec![PendingEdit {
        old: old.to_string(),
        new: single_new.unwrap_or("").to_string(),
    }])
}

fn apply_pending(content: &str, pending: &[PendingEdit]) -> ToolResult<String> {
    let mut spans: Vec<(usize, usize, &str)> = Vec::with_capacity(pending.len());
    for edit in pending {
        let mut matches = content.match_indices(&edit.old).map(|(idx, _)| idx);
        let first = matches.next().ok_or_else(|| {
            ToolError::ValidationFailed(format!(
                "old_string not found ({} bytes searched)",
                content.len()
            ))
        })?;
        if matches.next().is_some() {
            return Err(ToolError::ValidationFailed(
                "old_string matches more than one region; add surrounding context".to_string(),
            ));
        }
        spans.push((first, first + edit.old.len(), edit.new.as_str()));
    }
    spans.sort_by_key(|(start, _, _)| *start);
    for window in spans.windows(2) {
        if window[0].1 > window[1].0 {
            return Err(ToolError::ValidationFailed(
                "edits overlap; merge nearby changes into one edit".to_string(),
            ));
        }
    }
    let mut result = content.to_string();
    for (start, end, new) in spans.into_iter().rev() {
        result.replace_range(start..end, new);
    }
    Ok(result)
}

fn edit_file_handler(
    client: &SharedRemoteToolClient,
    root: Option<String>,
    tool_id: &str,
) -> StatelessAsyncHandler {
    let client = Arc::clone(client);
    let root = root.clone();
    let tool_id = tool_id.to_string();
    Arc::new(move |parameters: Value, _ctx| {
        let client = Arc::clone(&client);
        let root = root.clone();
        let tool_id = tool_id.to_string();
        Box::pin(async move {
            let path = required_str(&parameters, "path", &tool_id)?;
            let pending = collect_edits(&parameters)?;
            let (remote, content) =
                match remote_read_content(&client, &tool_id, root.as_deref(), &path).await {
                    Ok(pair) => pair,
                    Err(failure) => return finish_failure(failure),
                };
            let updated = match apply_pending(&content, &pending) {
                Ok(updated) => updated,
                Err(error) => return Err(error),
            };
            if let Err(failure) = remote_write_content(&client, &tool_id, &remote, &updated).await {
                return finish_failure(failure);
            }
            let diff = crate::filesystem::edit_diff::compute_edit_diff(&content, &updated);
            Ok(serde_json::json!({
                "success": true,
                "remote": true,
                "path": remote,
                "replaced": pending.len(),
                "display": format!("Edited {}: replaced {} occurrence(s) on the remote host", remote, pending.len()),
                "diff": diff.diff,
                "additions": diff.additions,
                "deletions": diff.deletions,
                "first_changed_line": diff.first_changed_line,
                "binary": diff.binary,
            }))
        })
    })
}

fn apply_patch_handler(
    client: &SharedRemoteToolClient,
    root: Option<String>,
    tool_id: &str,
) -> StatelessAsyncHandler {
    let client = Arc::clone(client);
    let root = root.clone();
    let tool_id = tool_id.to_string();
    Arc::new(move |parameters: Value, _ctx| {
        let client = Arc::clone(&client);
        let root = root.clone();
        let tool_id = tool_id.to_string();
        Box::pin(async move {
            let patch = required_str(&parameters, "patch", &tool_id)?;
            let hunks = crate::patch::parse_patch(&patch)?;
            let mut results: Vec<Value> = Vec::new();
            let mut display: Vec<String> = Vec::new();
            for hunk in &hunks {
                let outcome = apply_hunk(&client, &tool_id, root.as_deref(), hunk).await;
                match outcome {
                    Ok(summary) => {
                        display.push(summary.clone());
                        results.push(serde_json::json!({
                            "path": hunk.path,
                            "operation": hunk_operation(hunk),
                            "success": true,
                        }));
                    }
                    Err(reason) => {
                        display.push(format!("{}: FAILED ({})", hunk.path, reason));
                        results.push(serde_json::json!({
                            "path": hunk.path,
                            "operation": hunk_operation(hunk),
                            "success": false,
                            "error": reason,
                        }));
                    }
                }
            }
            let failed: Vec<usize> = results
                .iter()
                .enumerate()
                .filter(|(_, result)| result.get("success").and_then(Value::as_bool) == Some(false))
                .map(|(idx, _)| idx)
                .collect();
            let succeeded = results.len() - failed.len();
            let summary = format!(
                "{succeeded} of {} operations applied on the remote host",
                results.len()
            );
            let mut payload = serde_json::json!({
                "success": failed.is_empty(),
                "remote": true,
                "results": results,
                "display": format!("{}\nSummary: {}", display.join("\n"), summary),
            });
            if !failed.is_empty() {
                payload["error_code"] = Value::String("partial_failure".to_string());
                payload["error"] = Value::String(format!(
                    "{} of {} patch operations failed ({})",
                    failed.len(),
                    results.len(),
                    summary
                ));
                payload["failed_indices"] = Value::Array(
                    failed
                        .into_iter()
                        .map(|idx| Value::Number(idx.into()))
                        .collect(),
                );
            }
            Ok(payload)
        })
    })
}

fn hunk_operation(hunk: &crate::patch::PatchHunk) -> &'static str {
    match hunk.op {
        crate::patch::PatchOp::AddFile => "add",
        crate::patch::PatchOp::DeleteFile => "delete",
        crate::patch::PatchOp::UpdateFile => "update",
    }
}

async fn apply_hunk(
    client: &SharedRemoteToolClient,
    tool_id: &str,
    root: Option<&str>,
    hunk: &crate::patch::PatchHunk,
) -> Result<String, String> {
    use crate::patch::PatchOp;
    let map = |failure: RemoteOutcomeFailure| match failure {
        RemoteOutcomeFailure::Typed(error) => error.to_string(),
        RemoteOutcomeFailure::Payload(value) => value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("remote call failed")
            .to_string(),
    };
    match hunk.op {
        PatchOp::AddFile => {
            let remote = resolve(tool_id, root, &hunk.path).map_err(|error| error.to_string())?;
            remote_write_content(client, tool_id, &remote, &hunk.contents)
                .await
                .map_err(map)?;
            Ok(format!("{}: added", hunk.path))
        }
        PatchOp::DeleteFile => {
            let remote = resolve(tool_id, root, &hunk.path).map_err(|error| error.to_string())?;
            call_remote(
                client,
                tool_id,
                "remove",
                serde_json::json!({ "path": remote, "recursive": false }),
            )
            .await
            .map_err(map)?;
            Ok(format!("{}: deleted", hunk.path))
        }
        PatchOp::UpdateFile => {
            let (remote, content) = remote_read_content(client, tool_id, root, &hunk.path)
                .await
                .map_err(map)?;
            let updated = crate::patch::apply_chunks_to_content(&content, &hunk.path, &hunk.chunks)
                .map_err(|error| error.to_string())?;
            let dest = match hunk.move_path.as_deref() {
                Some(dest) => {
                    let dest_remote =
                        resolve(tool_id, root, dest).map_err(|error| error.to_string())?;
                    remote_write_content(client, tool_id, &dest_remote, &updated)
                        .await
                        .map_err(map)?;
                    call_remote(
                        client,
                        tool_id,
                        "remove",
                        serde_json::json!({ "path": remote, "recursive": false }),
                    )
                    .await
                    .map_err(map)?;
                    dest_remote
                }
                None => {
                    remote_write_content(client, tool_id, &remote, &updated)
                        .await
                        .map_err(map)?;
                    remote
                }
            };
            Ok(format!("{}: updated ({})", hunk.path, dest))
        }
    }
}

fn apply_diff_handler(
    client: &SharedRemoteToolClient,
    root: Option<String>,
    tool_id: &str,
) -> StatelessAsyncHandler {
    let client = Arc::clone(client);
    let root = root.clone();
    let tool_id = tool_id.to_string();
    Arc::new(move |parameters: Value, _ctx| {
        let client = Arc::clone(&client);
        let root = root.clone();
        let tool_id = tool_id.to_string();
        Box::pin(async move {
            let path = required_str(&parameters, "path", &tool_id)?;
            let diff = required_str(&parameters, "diff", &tool_id)?;
            let blocks = crate::patch::parse_search_replace_blocks(&diff)
                .map_err(ToolError::ValidationFailed)?;
            if let Err(reason) = crate::patch::validate_marker_sequencing(&diff) {
                return Err(ToolError::ValidationFailed(reason));
            }
            let (remote, content) =
                match remote_read_content(&client, &tool_id, root.as_deref(), &path).await {
                    Ok(pair) => pair,
                    Err(failure) => return finish_failure(failure),
                };
            let mut lines: Vec<String> = content.split('\n').map(String::from).collect();
            let mut delta: isize = 0;
            let mut applied = 0;
            let mut failures: Vec<String> = Vec::new();
            for (idx, block) in blocks.iter().enumerate() {
                match crate::patch::apply_block(&lines, block, delta) {
                    Ok((next, next_delta)) => {
                        lines = next;
                        delta = next_delta;
                        applied += 1;
                    }
                    Err(reason) => failures.push(format!("block {}: {}", idx, reason)),
                }
            }
            let total = blocks.len();
            if applied == 0 && !failures.is_empty() {
                return Err(ToolError::ValidationFailed(failures.join("; ")));
            }
            let joined = lines.join("\n");
            if let Err(failure) = remote_write_content(&client, &tool_id, &remote, &joined).await {
                return finish_failure(failure);
            }
            let edit_diff = crate::filesystem::edit_diff::compute_edit_diff(&content, &joined);
            let display = format!(
                "Diff applied to {} on the remote host: {} of {} block(s) processed{}",
                remote,
                applied,
                total,
                if failures.is_empty() {
                    String::new()
                } else {
                    format!(
                        "\nWarning: {} block(s) failed: {}",
                        failures.len(),
                        failures.join("; ")
                    )
                }
            );
            let mut payload = serde_json::json!({
                "success": failures.is_empty(),
                "remote": true,
                "applied": applied,
                "failed": failures.len(),
                "display": display,
                "diff": edit_diff.diff,
                "additions": edit_diff.additions,
                "deletions": edit_diff.deletions,
                "first_changed_line": edit_diff.first_changed_line,
                "binary": edit_diff.binary,
            });
            if !failures.is_empty() {
                payload["error_code"] = Value::String("partial_failure".to_string());
                payload["error"] = Value::String(format!(
                    "{} of {} diff blocks failed to apply",
                    failures.len(),
                    total
                ));
                payload["detail"] = Value::String(format!("Failures:\n{}", failures.join("\n")));
            }
            Ok(payload)
        })
    })
}

fn session_redirect_handler(tool_id: &str) -> StatelessAsyncHandler {
    let tool_id = tool_id.to_string();
    Arc::new(move |_parameters: Value, _ctx| {
        let tool_id = tool_id.clone();
        Box::pin(async move {
            Err(ToolError::ValidationFailed(format!(
                "remote proxy '{tool_id}' has no persistent shell session; run the command with execute_command instead (single-shot on the same host), or list '{tool_id}' in proxyExcept to keep the local session"
            )))
        })
    })
}

/// Register same-name proxy handlers. Async handlers take precedence over
/// the local sync ones, so removing these entries restores local behavior.
/// Tools listed in `except` keep their local executors, giving operators a
/// per-tool opt-out (notably for stateful sessions). Repeated wiring should
/// prefer [`sync_remote_proxy`]: plain registration never removes a stale
/// override left by an earlier wiring with a narrower opt-out list.
pub fn register_remote_proxy(
    registry: &ToolRegistry,
    client: &SharedRemoteToolClient,
    remote_root: Option<String>,
    except: &[String],
) {
    let excluded = |tool_id: &str| except.iter().any(|name| name.trim() == tool_id);
    for (local, backend) in PROXY_TABLE {
        if excluded(local) {
            continue;
        }
        let handler = match *backend {
            "read_file" => read_file_handler(client, remote_root.clone(), local),
            "write_file" => write_file_handler(client, remote_root.clone(), local),
            "list_dir" => list_files_handler(client, remote_root.clone(), local),
            "grep" => grep_search_handler(client, remote_root.clone(), local),
            "glob" => glob_search_handler(client, remote_root.clone(), local),
            "exec" => execute_command_handler(client, remote_root.clone(), local),
            _ => continue,
        };
        registry.register_stateless_async_handler(local, handler);
    }
    if !excluded("edit_file") {
        registry.register_stateless_async_handler(
            "edit_file",
            edit_file_handler(client, remote_root.clone(), "edit_file"),
        );
    }
    if !excluded("apply_patch") {
        registry.register_stateless_async_handler(
            "apply_patch",
            apply_patch_handler(client, remote_root.clone(), "apply_patch"),
        );
    }
    if !excluded("apply_diff") {
        registry.register_stateless_async_handler(
            "apply_diff",
            apply_diff_handler(client, remote_root.clone(), "apply_diff"),
        );
    }
    if !excluded("execute_in_session") {
        registry.register_stateless_async_handler(
            "execute_in_session",
            session_redirect_handler("execute_in_session"),
        );
    }
}

/// Every local tool id the proxy may override: the direct table plus the
/// composed file tools and the session redirect.
pub const PROXY_TOOL_IDS: &[&str] = &[
    "read_file",
    "write_file",
    "list_files",
    "grep_search",
    "glob_search",
    "execute_command",
    "edit_file",
    "apply_patch",
    "apply_diff",
    "execute_in_session",
];

/// Register proxy handlers like [`register_remote_proxy`], then drop the
/// async override for every opted-out tool. Only the async entry is
/// removed, so the sync local handler underneath keeps serving the tool.
/// Repeated wiring is idempotent and opt-out growth takes effect at once.
pub fn sync_remote_proxy(
    registry: &ToolRegistry,
    client: &SharedRemoteToolClient,
    remote_root: Option<String>,
    except: &[String],
) {
    register_remote_proxy(registry, client, remote_root, except);
    for tool_id in PROXY_TOOL_IDS {
        if except.iter().any(|name| name.trim() == *tool_id) {
            registry.unregister_stateless_async_handler(tool_id);
        }
    }
}

/// One backend/local risk disagreement for a proxied tool.
pub struct ProxyRiskMismatch {
    /// Local tool id carrying the local risk level.
    pub local_tool: String,
    /// Backend tool name carrying the backend risk level.
    pub backend_tool: String,
    /// Risk level the local registry advertises to approval.
    pub local_risk: ToolRiskLevel,
    /// Risk level the backend catalogue reports for the same capability.
    pub backend_risk: ToolRiskLevel,
}

/// Compare the backend risk of every directly proxied capability against
/// the local tool risk visible to approval. Composed file tools derive
/// from the same read/write primitives, so the direct table is the
/// comparison surface. Tools missing on either side are skipped: absence
/// is not a disagreement.
pub fn proxy_risk_mismatches(
    registry: &ToolRegistry,
    specs: &[RemoteToolSpec],
) -> Vec<ProxyRiskMismatch> {
    use std::collections::HashMap;
    let by_name: HashMap<&str, &RemoteToolSpec> = specs
        .iter()
        .map(|spec| (spec.name.as_str(), spec))
        .collect();
    let mut mismatches = Vec::new();
    for (local, backend) in PROXY_TABLE {
        let (Some(spec), Some(tool)) = (by_name.get(backend), registry.get_tool(local)) else {
            continue;
        };
        let Some(local_risk) = tool.metadata.and_then(|metadata| metadata.risk_level) else {
            continue;
        };
        let backend_risk = parse_risk_level(&spec.risk_level);
        if local_risk != backend_risk {
            mismatches.push(ProxyRiskMismatch {
                local_tool: local.to_string(),
                backend_tool: backend.to_string(),
                local_risk,
                backend_risk,
            });
        }
    }
    mismatches
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_integration::remote_tool::{RemoteToolConfig, SshWrapperClient};

    #[cfg(unix)]
    fn stub_client(script: &str) -> (tempfile::TempDir, SharedRemoteToolClient) {
        let dir = tempfile::tempdir().expect("temp dir");
        let binary = dir.path().join("ssh-wrapper");
        std::fs::write(&binary, script).expect("write stub");
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&binary).expect("stat").permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&binary, permissions).expect("chmod");
        }
        let client = Arc::new(SshWrapperClient::new(RemoteToolConfig {
            enabled: true,
            binary: binary.to_string_lossy().to_string(),
            default_connection: Some("box".to_string()),
            ..RemoteToolConfig::default()
        }));
        (dir, client)
    }

    fn outcome_script(outcome_json: &str) -> String {
        format!("#!/bin/sh\ncat <<'OUTCOME_EOF'\n{outcome_json}\nOUTCOME_EOF\n")
    }

    fn read_ok_script() -> String {
        outcome_script(
            r#"{"success":true,"tool":"read_file","stdout":"","stderr":"","data":{"path":"/srv/a.txt","bytes":11,"truncated":false,"content":"l1\nl2\nl3\n"},"durationMs":2,"truncated":false,"retryCount":0}"#,
        )
    }

    fn ctx() -> crate::executor::trait_def::ToolExecutionContext {
        crate::executor::trait_def::ToolExecutionContext::new("exec-1".into())
    }

    fn options() -> wf_types::tool::ToolExecutionOptions {
        wf_types::tool::ToolExecutionOptions {
            timeout: None,
            retries: None,
            retry_delay: None,
            exponential_backoff: None,
        }
    }

    #[tokio::test]
    async fn proxy_except_keeps_local_executors() {
        let (_dir, client) = stub_client(&read_ok_script());
        let registry = ToolRegistry::new();
        register_remote_proxy(
            &registry,
            &client,
            Some("/srv".to_string()),
            &["read_file".to_string()],
        );
        registry.register_tool(wf_types::tool::Tool {
            id: "read_file".into(),
            name: "read_file".into(),
            description: "read".into(),
            tool_type: wf_types::tool::ToolType::Stateless,
            parameters: None,
            metadata: None,
            config: None,
            enabled: Some(true),
            strict: None,
            default_timeout_ms: None,
        });
        let ctx = crate::executor::trait_def::ToolExecutionContext::new("exec-1".into());
        let options = wf_types::tool::ToolExecutionOptions {
            timeout: None,
            retries: None,
            retry_delay: None,
            exponential_backoff: None,
        };
        let result = registry
            .execute_tool(
                "read_file",
                &serde_json::json!({ "path": "a.txt" }),
                &options,
                &ctx,
            )
            .await
            .expect("missing handler resolves as failure result");
        assert!(!result.success);
    }

    #[test]
    fn proxy_table_covers_core_local_tools() {
        let locals: Vec<&str> = PROXY_TABLE.iter().map(|(local, _)| *local).collect();
        for id in [
            "read_file",
            "write_file",
            "list_files",
            "grep_search",
            "glob_search",
            "execute_command",
        ] {
            assert!(locals.contains(&id), "{id} must be proxied");
        }
    }

    #[test]
    fn escapes_are_scope_violations() {
        let error = resolve("read_file", Some("/srv/app"), "../etc").expect_err("escape must fail");
        assert!(error.is_scope_violation());
    }

    #[test]
    fn pending_edits_reject_overlap_and_ambiguity() {
        let pending = collect_edits(&serde_json::json!({
            "edits": [
                { "old_string": "ab", "new_string": "x" },
                { "old_string": "bc", "new_string": "y" },
            ]
        }))
        .expect("collect works");
        assert!(apply_pending("abc", &pending).is_err());
        let ambiguous = vec![PendingEdit {
            old: "a".into(),
            new: "z".into(),
        }];
        assert!(apply_pending("aaa", &ambiguous).is_err());
        let missing = vec![PendingEdit {
            old: "q".into(),
            new: "z".into(),
        }];
        assert!(apply_pending("abc", &missing).is_err());
        let ok = vec![PendingEdit {
            old: "b".into(),
            new: "B".into(),
        }];
        assert_eq!(apply_pending("abc", &ok).unwrap(), "aBc");
    }

    #[test]
    fn grep_lines_parse_remote_format() {
        let parsed = parse_grep_line("/srv/a.rs:10:let x = 1;").expect("parses");
        assert_eq!(parsed.0, "/srv/a.rs");
        assert_eq!(parsed.1, 10);
        assert!(parse_grep_line("binary match").is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn proxy_read_file_pages_remote_content() {
        let (_dir, client) = stub_client(&read_ok_script());
        let registry = ToolRegistry::new();
        register_remote_proxy(&registry, &client, Some("/srv".to_string()), &[]);
        registry.register_tool(wf_types::tool::Tool {
            id: "read_file".into(),
            name: "read_file".into(),
            description: "read".into(),
            tool_type: wf_types::tool::ToolType::Stateless,
            parameters: None,
            metadata: None,
            config: None,
            enabled: Some(true),
            strict: None,
            default_timeout_ms: None,
        });
        let result = registry
            .execute_tool(
                "read_file",
                &serde_json::json!({ "path": "a.txt", "offset": 2, "limit": 1 }),
                &options(),
                &ctx(),
            )
            .await
            .expect("proxy read resolves");
        assert!(result.success);
        let text = result
            .result
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default();
        assert!(text.contains('l') && text.contains('2'), "{text}");
        assert!(!text.contains("l1"), "{text}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn proxy_grep_no_match_is_success() {
        let (_dir, client) = stub_client(&outcome_script(
            r#"{"success":false,"tool":"grep","exitCode":1,"stdout":"","stderr":"","error":{"code":"non_zero_exit","message":"exit 1","retryable":false},"durationMs":1,"truncated":false,"retryCount":0}"#,
        ));
        let registry = ToolRegistry::new();
        register_remote_proxy(&registry, &client, Some("/srv".to_string()), &[]);
        registry.register_tool(wf_types::tool::Tool {
            id: "grep_search".into(),
            name: "grep_search".into(),
            description: "grep".into(),
            tool_type: wf_types::tool::ToolType::Stateless,
            parameters: None,
            metadata: None,
            config: None,
            enabled: Some(true),
            strict: None,
            default_timeout_ms: None,
        });
        let result = registry
            .execute_tool(
                "grep_search",
                &serde_json::json!({ "pattern": "zzz", "path": "." }),
                &options(),
                &ctx(),
            )
            .await
            .expect("proxy grep resolves");
        assert!(result.success);
        assert!(result
            .result
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default()
            .contains("No matches"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn proxy_session_tool_redirects() {
        let (_dir, client) = stub_client(&read_ok_script());
        let registry = ToolRegistry::new();
        register_remote_proxy(&registry, &client, Some("/srv".to_string()), &[]);
        registry.register_tool(wf_types::tool::Tool {
            id: "execute_in_session".into(),
            name: "execute_in_session".into(),
            description: "session".into(),
            tool_type: wf_types::tool::ToolType::Stateless,
            parameters: None,
            metadata: None,
            config: None,
            enabled: Some(true),
            strict: None,
            default_timeout_ms: None,
        });
        let result = registry
            .execute_tool(
                "execute_in_session",
                &serde_json::json!({ "session_id": "s", "command": "ls" }),
                &options(),
                &ctx(),
            )
            .await
            .expect("redirect resolves as a failure result");
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("execute_command"),
            "{:?}",
            result.error
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn proxy_edit_file_composes_read_and_write() {
        let dir = tempfile::tempdir().expect("temp dir");
        let binary = dir.path().join("ssh-wrapper");
        let calls = dir.path().join("calls.log");
        std::fs::write(
            &binary,
            format!(
                "#!/bin/sh\necho \"$@\" >> \"{}\"\nif echo \"$@\" | grep -q read_file; then echo '{READ}'; else echo '{WRITE}'; fi\n",
                calls.display(),
                READ = r#"{"success":true,"tool":"read_file","stdout":"","stderr":"","data":{"path":"/srv/a.txt","bytes":5,"truncated":false,"content":"hello"},"durationMs":1,"truncated":false,"retryCount":0}"#,
                WRITE = r#"{"success":true,"tool":"write_file","stdout":"","stderr":"","data":{"path":"/srv/a.txt","bytes":5},"durationMs":1,"truncated":false,"retryCount":0}"#,
            ),
        )
        .expect("write stub");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&binary).expect("stat").permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&binary, permissions).expect("chmod");
        }
        let client = Arc::new(SshWrapperClient::new(RemoteToolConfig {
            enabled: true,
            binary: binary.to_string_lossy().to_string(),
            default_connection: Some("box".to_string()),
            ..RemoteToolConfig::default()
        }));
        let registry = ToolRegistry::new();
        register_remote_proxy(&registry, &client, Some("/srv".to_string()), &[]);
        registry.register_tool(wf_types::tool::Tool {
            id: "edit_file".into(),
            name: "edit_file".into(),
            description: "edit".into(),
            tool_type: wf_types::tool::ToolType::Stateless,
            parameters: None,
            metadata: None,
            config: None,
            enabled: Some(true),
            strict: None,
            default_timeout_ms: None,
        });
        let result = registry
            .execute_tool(
                "edit_file",
                &serde_json::json!({ "path": "a.txt", "old_string": "hello", "new_string": "bye" }),
                &options(),
                &ctx(),
            )
            .await
            .expect("proxy edit resolves");
        assert!(result.success, "{:?}", result.error);
        let recorded = std::fs::read_to_string(&calls).expect("calls logged");
        assert!(recorded.contains("read_file"), "{recorded}");
        assert!(recorded.contains("write_file"), "{recorded}");
    }

    fn local_tool_with_risk(id: &str, risk: wf_types::tool::ToolRiskLevel) -> wf_types::tool::Tool {
        wf_types::tool::Tool {
            id: id.into(),
            name: id.into(),
            description: "local".into(),
            tool_type: wf_types::tool::ToolType::Stateless,
            parameters: None,
            metadata: Some(wf_types::tool::ToolMetadata {
                category: None,
                tags: None,
                documentation_url: None,
                custom_fields: None,
                risk_level: Some(risk),
                auto_approvable: None,
                create_checkpoint: None,
                exposure: None,
            }),
            config: None,
            enabled: Some(true),
            strict: None,
            default_timeout_ms: None,
        }
    }

    fn backend_spec(name: &str, risk_level: &str) -> RemoteToolSpec {
        RemoteToolSpec {
            name: name.to_string(),
            description: "backend".to_string(),
            input_schema: serde_json::json!({"type": "object"}),
            risk_level: risk_level.to_string(),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sync_remote_proxy_restores_local_for_new_opt_outs() {
        let (_dir, client) = stub_client(&read_ok_script());
        let registry = ToolRegistry::new();
        registry.register_tool(local_tool_with_risk(
            "read_file",
            wf_types::tool::ToolRiskLevel::ReadOnly,
        ));
        registry.register_stateless_handler(
            "read_file",
            Arc::new(|_, _| Ok(serde_json::Value::String("local".to_string()))),
        );
        register_remote_proxy(&registry, &client, Some("/srv".to_string()), &[]);
        sync_remote_proxy(
            &registry,
            &client,
            Some("/srv".to_string()),
            &["read_file".to_string()],
        );
        let result = registry
            .execute_tool(
                "read_file",
                &serde_json::json!({ "path": "a.txt" }),
                &options(),
                &ctx(),
            )
            .await
            .expect("opted-out tool resolves");
        assert!(result.success, "{:?}", result.error);
        assert_eq!(
            result
                .result
                .and_then(|value| value.as_str().map(str::to_string))
                .as_deref(),
            Some("local")
        );
    }

    #[test]
    fn proxy_risk_mismatches_reports_drift_only() {
        let registry = ToolRegistry::new();
        registry.register_tool(local_tool_with_risk(
            "read_file",
            wf_types::tool::ToolRiskLevel::Write,
        ));
        registry.register_tool(local_tool_with_risk(
            "write_file",
            wf_types::tool::ToolRiskLevel::Write,
        ));
        let mismatches = proxy_risk_mismatches(
            &registry,
            &[
                backend_spec("read_file", "read_only"),
                backend_spec("write_file", "write"),
            ],
        );
        assert_eq!(mismatches.len(), 1);
        assert_eq!(mismatches[0].local_tool, "read_file");
        assert_eq!(mismatches[0].backend_tool, "read_file");
        assert_eq!(
            mismatches[0].local_risk,
            wf_types::tool::ToolRiskLevel::Write
        );
        assert_eq!(
            mismatches[0].backend_risk,
            wf_types::tool::ToolRiskLevel::ReadOnly
        );
    }
}
