use std::path::{Component, Path, PathBuf};

use super::actions::{finish_in, param, ActionOutcome, ActionRequest};
use super::config::{command_timeout_ms, validated_request_dir};
use super::runner::run_git;
use super::types::{GitError, GitResult};
use crate::infra::context::ApiContext;

/// Repository lifecycle actions that do not require an existing repository
/// at the request directory: `repo.init` and `repo.clone`.
pub fn handle(
    ctx: &ApiContext,
    dir: Option<&Path>,
    action: &str,
    request: &ActionRequest,
) -> Option<GitResult<ActionOutcome>> {
    match action {
        "repo.init" => Some(repo_init(ctx, action, dir)),
        "repo.clone" => Some(repo_clone(ctx, action, request, dir)),
        _ => None,
    }
}

fn validate_clone_url(raw: &str) -> GitResult<String> {
    let url = raw.trim();
    if url.is_empty()
        || url.len() > 2048
        || url.starts_with('-')
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(GitError::Precondition("invalid clone url".to_string()));
    }
    Ok(url.to_string())
}

fn validate_clone_path(raw: &str) -> GitResult<PathBuf> {
    let path = Path::new(raw.trim());
    if !path.is_absolute() {
        return Err(GitError::Precondition(
            "clone target path must be absolute".to_string(),
        ));
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(GitError::PathEscape(
            "clone target path must not contain '..'".to_string(),
        ));
    }
    let Some(parent) = path.parent() else {
        return Err(GitError::Precondition(
            "clone target path has no parent directory".to_string(),
        ));
    };
    if !parent.is_dir() {
        return Err(GitError::Precondition(format!(
            "clone parent directory does not exist: {}",
            parent.display()
        )));
    }
    if path.exists() {
        let empty = std::fs::read_dir(path)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false);
        if !empty {
            return Err(GitError::Precondition(format!(
                "clone target path already exists and is not empty: {}",
                path.display()
            )));
        }
    }
    Ok(path.to_path_buf())
}

fn repo_init(
    ctx: &ApiContext,
    action: &str,
    dir: Option<&Path>,
) -> GitResult<ActionOutcome> {
    let dir = validated_request_dir(ctx, dir)?;
    run_git(
        ctx,
        &dir,
        &["init"],
        command_timeout_ms(ctx, false),
    )?;
    Ok(finish_in(
        action,
        format!("initialized repository at {}", dir.display()),
        "git init".to_string(),
        dir.to_string_lossy().to_string(),
    ))
}

fn repo_clone(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    dir: Option<&Path>,
) -> GitResult<ActionOutcome> {
    let base = validated_request_dir(ctx, dir)?;
    let url = validate_clone_url(&param(request, "url")?)?;
    let target = validate_clone_path(&param(request, "path")?)?;
    let parent = target
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| base.clone());
    let target_text = target.to_string_lossy().to_string();
    run_git(
        ctx,
        &parent,
        &["clone", "--", url.as_str(), target_text.as_str()],
        command_timeout_ms(ctx, true),
    )?;
    Ok(finish_in(
        action,
        format!("cloned repository into {target_text}"),
        format!("git clone {url} {target_text}"),
        target_text,
    ))
}
