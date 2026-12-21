use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::config::repo_root_for;
use super::registry::{acquire_write_lock, action_spec};
use super::types::{DangerLevel, GitError, GitResult};
use crate::infra::context::ApiContext;

mod branch;
mod commit;
mod history;
mod ignore;
mod remote;
mod staging;
mod stash;
mod submodule;
mod tag;
mod undo;
mod worktree;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionRequest {
    pub action: String,
    pub params: HashMap<String, String>,
    #[serde(default)]
    pub confirm: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActionOutcome {
    pub action: String,
    pub ok: bool,
    pub message: String,
    pub echo: String,
    /// Absolute workspace directory the client should switch to, when the
    /// action moves the working context (worktree switch, submodule enter).
    /// Absent for every other action; old clients ignore the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
}

pub(crate) fn param(request: &ActionRequest, key: &str) -> GitResult<String> {
    request
        .params
        .get(key)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| GitError::Precondition(format!("missing param '{key}'")))
}

pub(crate) fn optional_param(request: &ActionRequest, key: &str) -> Option<String> {
    request
        .params
        .get(key)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(crate) fn require_confirm(
    request: &ActionRequest,
    expected: &str,
    action: &str,
) -> GitResult<()> {
    match request.confirm.as_deref().map(str::trim) {
        Some(confirm) if confirm == expected && !expected.is_empty() => Ok(()),
        _ => Err(GitError::ConfirmRequired(action.to_string())),
    }
}

pub(crate) fn validate_ref_token(raw: &str) -> GitResult<()> {
    if raw.is_empty()
        || raw.len() > 128
        || raw.starts_with('-')
        || !raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "^~_-./".contains(c))
    {
        return Err(GitError::Precondition(format!("invalid ref '{raw}'")));
    }
    Ok(())
}

pub(crate) fn parse_commit_list(raw: &str) -> GitResult<Vec<String>> {
    let commits: Vec<String> = raw
        .split([',', ' ', '\t', '\n'])
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(ToString::to_string)
        .collect();
    if commits.is_empty() {
        return Err(GitError::Precondition(
            "commits must not be empty".to_string(),
        ));
    }
    for commit in &commits {
        validate_ref_token(commit)?;
    }
    Ok(commits)
}

pub(crate) fn validate_branch_name(name: &str) -> GitResult<()> {
    if name.is_empty() || name.len() > 256 {
        return Err(GitError::Precondition(
            "branch must be 1..=256 chars".to_string(),
        ));
    }
    if name.contains('\0') || name.contains("..") || name.contains(' ') || name.starts_with('-') {
        return Err(GitError::Precondition(format!("invalid branch '{name}'")));
    }
    Ok(())
}

pub(crate) fn echo_of(action: &str, argv: &[String]) -> String {
    let mut parts = vec!["git".to_string()];
    parts.extend(argv.iter().cloned());
    let _ = action;
    parts.join(" ")
}

pub(crate) fn finish(action: &str, message: String, echo: String) -> ActionOutcome {
    ActionOutcome {
        action: action.to_string(),
        ok: true,
        message,
        echo,
        directory: None,
    }
}

/// Outcome variant that moves the client working context to `directory`.
/// The path must already be validated and absolute by the caller.
pub(crate) fn finish_in(
    action: &str,
    message: String,
    echo: String,
    directory: String,
) -> ActionOutcome {
    ActionOutcome {
        action: action.to_string(),
        ok: true,
        message,
        echo,
        directory: Some(directory),
    }
}

pub fn execute_action(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
    request: &ActionRequest,
) -> GitResult<ActionOutcome> {
    let action = request.action.trim();
    if action.is_empty() {
        return Err(GitError::UnknownAction(String::new()));
    }
    let spec = action_spec(action)?;
    if !spec.available {
        return Err(GitError::Unavailable(
            spec.unavailable_reason
                .unwrap_or("action unavailable")
                .to_string(),
        ));
    }
    if spec.danger == DangerLevel::Readonly && action == "refresh" {
        let fp = super::queries::fingerprint(ctx, dir).map_err(crate::ApiError::from);
        return match fp {
            Ok(_) => Ok(ActionOutcome {
                action: action.to_string(),
                ok: true,
                message: "refreshed".to_string(),
                echo: "git status --porcelain=v2 --branch".to_string(),
                directory: None,
            }),
            Err(e) => Err(GitError::Command(e.to_string())),
        };
    }
    if spec.danger == DangerLevel::Readonly {
        return Err(GitError::Precondition(format!(
            "readonly action '{action}' is not dispatched through the write entry"
        )));
    }
    let _guard = acquire_write_lock();
    let outcome = dispatch_write(ctx, dir, action, request)?;
    if action != "undo" && action != "redo" {
        undo::clear_redo_after_write(ctx, dir);
    }
    Ok(outcome)
}

fn dispatch_write(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
    action: &str,
    request: &ActionRequest,
) -> GitResult<ActionOutcome> {
    let root = repo_root_for(ctx, dir)?;
    if let Some(res) = undo::handle(ctx, action, request, &root) {
        return res;
    }
    if let Some(res) = staging::handle(ctx, action, request, &root) {
        return res;
    }
    if let Some(res) = commit::handle(ctx, action, request, &root) {
        return res;
    }
    if let Some(res) = stash::handle(ctx, action, request, &root) {
        return res;
    }
    if let Some(res) = branch::handle(ctx, action, request, &root) {
        return res;
    }
    if let Some(res) = history::handle(ctx, action, request, &root) {
        return res;
    }
    if let Some(res) = remote::handle(ctx, action, request, &root) {
        return res;
    }
    if let Some(res) = tag::handle(ctx, action, request, &root) {
        return res;
    }
    if let Some(res) = submodule::handle(ctx, action, request, &root) {
        return res;
    }
    if let Some(res) = worktree::handle(ctx, action, request, &root) {
        return res;
    }
    if let Some(res) = ignore::handle(ctx, action, request, &root) {
        return res;
    }
    Err(GitError::UnknownAction(action.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(action: &str) -> ActionRequest {
        ActionRequest {
            action: action.to_string(),
            params: HashMap::new(),
            confirm: None,
        }
    }

    #[tokio::test]
    async fn unknown_action_rejected() {
        let ctx = ApiContext::new(
            wf_storage::context::StorageContext::new_memory(),
            std::sync::Arc::new(wf_resource::registry::ResourceRegistries::new()),
        );
        let err = execute_action(&ctx, None, &request("nope.missing")).unwrap_err();
        assert!(matches!(err, GitError::UnknownAction(_)));
    }

    #[tokio::test]
    async fn missing_param_and_confirm_rejected_without_touching_git() {
        let ctx = ApiContext::new(
            wf_storage::context::StorageContext::new_memory(),
            std::sync::Arc::new(wf_resource::registry::ResourceRegistries::new()),
        );
        let err = execute_action(&ctx, None, &request("branch.delete")).unwrap_err();
        assert!(matches!(
            err,
            GitError::NotEnabled | GitError::Precondition(_) | GitError::ConfirmRequired(_)
        ));
    }

    #[test]
    fn commit_list_parser_splits_and_validates_tokens() {
        let parsed = parse_commit_list("abc123, def456\nghi789").unwrap();
        assert_eq!(parsed, vec!["abc123", "def456", "ghi789"]);
        assert!(parse_commit_list("").is_err());
        assert!(parse_commit_list("abc;rm").is_err());
        assert!(parse_commit_list("--upload-pack=x").is_err());
    }

    #[test]
    fn ref_token_rejects_option_shapes_and_spaces() {
        assert!(validate_ref_token("origin/main").is_ok());
        assert!(validate_ref_token("HEAD~2").is_ok());
        assert!(validate_ref_token("has space").is_err());
        assert!(validate_ref_token("-n").is_err());
        assert!(validate_ref_token("").is_err());
    }
}
