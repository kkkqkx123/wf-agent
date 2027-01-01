use crate::git::config::command_timeout_ms;
use crate::git::queries::worktrees;
use crate::git::runner::run_git;
use crate::git::types::{GitError, GitResult};
use crate::infra::context::ApiContext;

use super::{
    echo_of, finish, finish_in, param, require_confirm, validate_branch_name, ActionOutcome,
    ActionRequest,
};

pub fn handle(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> Option<GitResult<ActionOutcome>> {
    match action {
        "worktree.add" => Some(worktree_add(ctx, action, request, root)),
        "worktree.remove" => Some(worktree_remove(ctx, action, request, root)),
        "worktree.switch" => Some(worktree_switch(ctx, action, request, root)),
        "worktree.open" => Some(worktree_open(action, request)),
        "worktree.prune" => Some(worktree_prune(ctx, action, request, root)),
        _ => None,
    }
}

fn worktree_prune(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    require_confirm(request, "prune-worktrees", action)?;
    let argv = vec!["worktree".to_string(), "prune".to_string()];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(ctx, root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(
        action,
        "pruned stale worktree entries".to_string(),
        echo,
    ))
}

fn worktree_add(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let path = param(request, "path")?;
    let branch = param(request, "branch")?;
    validate_branch_name(&branch)?;
    let argv = vec![
        "worktree".to_string(),
        "add".to_string(),
        path.clone(),
        branch.clone(),
    ];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(ctx, root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("added worktree {path}"), echo))
}

fn worktree_remove(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let path = param(request, "path")?;
    require_confirm(request, &path, action)?;
    let argv = vec!["worktree".to_string(), "remove".to_string(), path.clone()];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(ctx, root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("removed worktree {path}"), echo))
}

fn worktree_switch(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let wanted = param(request, "path")?;
    let entries = worktrees(ctx, Some(root))?;
    let hit = entries
        .iter()
        .find(|e| e.path == wanted || e.branch == wanted);
    match hit {
        Some(entry) => Ok(finish_in(
            action,
            format!("switch to worktree {}", entry.path),
            format!("cd {}", entry.path),
            entry.path.clone(),
        )),
        None => Err(GitError::Precondition(format!(
            "'{wanted}' is not a registered worktree of this repository"
        ))),
    }
}

fn worktree_open(action: &str, request: &ActionRequest) -> GitResult<ActionOutcome> {
    let path = param(request, "path")?;
    Ok(finish(
        action,
        format!("open worktree {path} in terminal"),
        format!("cd {path}"),
    ))
}
