use crate::git::config::{command_timeout_ms, is_nested_repo_path, validate_repo_path};
use crate::git::runner::run_git;
use crate::git::types::{GitError, GitResult};
use crate::infra::context::ApiContext;

use super::{
    echo_of, finish, optional_bool_param, optional_param, param, parse_paths_param,
    require_confirm, ActionOutcome, ActionRequest,
};

pub fn handle(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> Option<GitResult<ActionOutcome>> {
    match action {
        "stash.push" => Some(stash_push(ctx, action, request, root)),
        "stash.pop" | "stash.apply" => Some(stash_pop_apply(ctx, action, request, root)),
        "stash.drop" => Some(stash_drop(ctx, action, request, root)),
        "stash.to-branch" => Some(stash_to_branch(ctx, action, request, root)),
        "stash.rename" => Some(stash_rename(ctx, action, request, root)),
        _ => None,
    }
}

/// Resolve a stash target reference. An explicit `id` (full stash
/// commit oid) locates the entry by identity, since indexes drift;
/// otherwise `index` selects by position, strictly parsed.
fn resolve_stash_ref(
    ctx: &ApiContext,
    root: &std::path::Path,
    timeout: u64,
    request: &ActionRequest,
) -> GitResult<String> {
    if let Some(id) = optional_param(request, "id") {
        if !(id.len() == 40 || id.len() == 64) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(GitError::Precondition("invalid stash id".to_string()));
        }
        let out = run_git(ctx, root, &["stash", "list", "--format=%H"], timeout)?;
        for (index, line) in out.stdout.lines().enumerate() {
            if line.trim().eq_ignore_ascii_case(&id) {
                return Ok(format!("stash@{{{index}}}"));
            }
        }
        return Err(GitError::Precondition(format!("unknown stash id '{id}'")));
    }
    let raw = optional_param(request, "index").unwrap_or_else(|| "0".to_string());
    let index: usize = raw
        .trim()
        .parse()
        .map_err(|_| GitError::Precondition("index must be a number".to_string()))?;
    Ok(format!("stash@{{{index}}}"))
}

fn stash_push(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let message = optional_param(request, "message").unwrap_or_default();
    if message.len() > 1024 {
        return Err(GitError::Precondition("message too long".to_string()));
    }
    let mut argv: Vec<String> = vec!["stash".to_string(), "push".to_string()];
    if !message.is_empty() {
        argv.push("-m".to_string());
        argv.push(message.clone());
    }
    let include_untracked = optional_bool_param(request, "include_untracked")?;
    let paths = parse_paths_param(request, "paths")?;
    if !paths.is_empty() {
        for path in &paths {
            validate_repo_path(root, path)?;
            if is_nested_repo_path(root, path) {
                return Err(GitError::Precondition(format!(
                    "path is inside a nested repository: {path}"
                )));
            }
        }
        // Drop entries already covered by a listed parent directory so
        // the pathspec set stays minimal.
        let mut unique: Vec<String> = Vec::new();
        for path in paths {
            if !unique.contains(&path)
                && !unique
                    .iter()
                    .any(|kept| path.starts_with(&format!("{kept}/")))
            {
                unique.push(path);
            }
        }
        argv.push("--include-untracked".to_string());
        argv.push("--".to_string());
        argv.extend(unique);
    } else if include_untracked {
        argv.push("--include-untracked".to_string());
    }
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(ctx, root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, "stashed".to_string(), echo))
}

fn stash_pop_apply(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let target = resolve_stash_ref(ctx, root, command_timeout_ms(ctx, false), request)?;
    let sub = if action == "stash.pop" {
        "pop"
    } else {
        "apply"
    };
    let argv = vec!["stash".to_string(), sub.to_string(), target.clone()];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(ctx, root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("{sub} {target}"), echo))
}

fn stash_drop(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let target = resolve_stash_ref(ctx, root, command_timeout_ms(ctx, false), request)?;
    require_confirm(request, &target, action)?;
    let argv = vec!["stash".to_string(), "drop".to_string(), target.clone()];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(ctx, root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("dropped {target}"), echo))
}

fn stash_to_branch(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let branch = param(request, "branch")?;
    super::validate_branch_name(&branch)?;
    let target = resolve_stash_ref(ctx, root, command_timeout_ms(ctx, false), request)?;
    let argv = vec![
        "stash".to_string(),
        "branch".to_string(),
        branch.clone(),
        target.clone(),
    ];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(ctx, root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("stash {target} to {branch}"), echo))
}

fn stash_rename(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let message = param(request, "message")?;
    let target = resolve_stash_ref(ctx, root, command_timeout_ms(ctx, false), request)?;
    let commit = run_git(
        ctx,
        root,
        &["rev-parse", &target],
        command_timeout_ms(ctx, false),
    )?
    .stdout
    .trim()
    .to_string();
    let _ = run_git(
        ctx,
        root,
        &["stash", "drop", &target],
        command_timeout_ms(ctx, false),
    );
    let argv = vec![
        "stash".to_string(),
        "store".to_string(),
        "-m".to_string(),
        message.clone(),
        commit,
    ];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(ctx, root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("renamed stash {target}"), echo))
}
