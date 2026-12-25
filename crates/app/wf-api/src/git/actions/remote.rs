use crate::git::config::{command_timeout_ms, validate_branch_ref, validate_remote_name};
use crate::git::queries::{current_branch_name, resolve_push_target, upstream_short};
use crate::git::runner::{run_git, run_git_streaming};
use crate::git::types::{GitError, GitResult, NetworkErrorKind};
use crate::infra::context::ApiContext;
use wf_types::events::{BaseEvent, EventType};

use super::{
    echo_of, finish, optional_bool_param, optional_param, param, require_confirm, ActionOutcome,
    ActionRequest,
};

pub fn handle(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> Option<GitResult<ActionOutcome>> {
    match action {
        "push" => Some(push(ctx, action, request, root)),
        "push.force" => Some(push_force(ctx, action, request, root)),
        "pull" => Some(pull(ctx, action, request, root)),
        "fetch" => Some(fetch(ctx, action, request, root)),
        "remote.add" => Some(remote_add(ctx, action, request, root)),
        "remote.remove" => Some(remote_remove(ctx, action, request, root)),
        "remote.set-url" => Some(remote_set_url(ctx, action, request, root)),
        _ => None,
    }
}

fn publish_progress(ctx: &ApiContext, action: &str, key: &str, line: &str, done: bool) {
    let mut metadata = std::collections::HashMap::new();
    metadata.insert("source".to_string(), serde_json::json!("action-progress"));
    metadata.insert("action".to_string(), serde_json::json!(action));
    metadata.insert("progress_key".to_string(), serde_json::json!(key));
    metadata.insert("line".to_string(), serde_json::json!(line));
    metadata.insert("done".to_string(), serde_json::json!(done));
    let event = BaseEvent {
        id: wf_common::generate_id(),
        r#type: EventType::GitProgress,
        timestamp: wf_common::now(),
        workflow_id: None,
        execution_id: None,
        agent_loop_id: None,
        event_name: Some("git.progress".to_string()),
        metadata: Some(metadata),
    };
    let _ = ctx.event_bus.publish(event);
}

/// Classify a network command failure from git's own diagnostic text while
/// preserving the original output for the caller.
pub(crate) fn classify_network_failure(detail: &str) -> Option<NetworkErrorKind> {
    let lower = detail.to_ascii_lowercase();
    let contains_any = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));
    if contains_any(&[
        "host key verification failed",
        "remote host identification has changed",
        "host key for",
    ]) {
        return Some(NetworkErrorKind::HostKey);
    }
    if contains_any(&[
        "pre-receive hook declined",
        "update hook declined",
        "hook declined",
        "remote rejected",
        "[remote rejected]",
        "[rejected]",
        "non-fast-forward",
        "failed to push some refs",
        "protected branch",
    ]) {
        return Some(NetworkErrorKind::Rejected);
    }
    if contains_any(&[
        "authentication failed",
        "could not read username",
        "could not read password",
        "terminal prompts disabled",
        "invalid username or password",
        "support for password authentication was removed",
        "http basic: access denied",
        "permission denied (publickey",
        "authentication required",
        "access denied",
        "returned error: 401",
        "returned error: 403",
    ]) {
        return Some(NetworkErrorKind::Auth);
    }
    if contains_any(&[
        "could not resolve host",
        "could not resolve hostname",
        "unable to access",
        "failed to connect",
        "connection timed out",
        "connection refused",
        "network is unreachable",
        "connection reset",
        "ssl certificate problem",
        "temporary failure in name resolution",
        "early eof",
        "remote end hung up unexpectedly",
        "gnutls_handshake",
        "proxyconnect",
    ]) {
        return Some(NetworkErrorKind::Network);
    }
    None
}

fn map_network_error(err: GitError) -> GitError {
    match err {
        GitError::Command(detail) => match classify_network_failure(&detail) {
            Some(kind) => GitError::Network { kind, detail },
            None => GitError::Command(detail),
        },
        other => other,
    }
}

/// Run a network command, streaming `--progress` stderr lines as
/// GitProgress bus events when the caller passed a `progress_key`. Without
/// a key the command runs through the plain blocking runner.
fn run_network(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
    argv: &[String],
) -> GitResult<()> {
    let timeout = command_timeout_ms(ctx, true);
    match optional_param(request, "progress_key") {
        Some(key) => {
            let owned: Vec<String> = argv.to_vec();
            let mut streamed = vec![owned[0].clone(), "--progress".to_string()];
            streamed.extend(owned[1..].iter().cloned());
            let refs: Vec<&str> = streamed.iter().map(String::as_str).collect();
            let outcome = run_git_streaming(ctx, root, &refs, timeout, &|line| {
                publish_progress(ctx, action, &key, line, false);
            });
            publish_progress(ctx, action, &key, "", true);
            outcome.map(|_| ()).map_err(map_network_error)
        }
        None => {
            let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
            run_git(ctx, root, &refs, timeout)
                .map(|_| ())
                .map_err(map_network_error)
        }
    }
}

fn push_inner(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
    force: bool,
) -> GitResult<ActionOutcome> {
    let timeout = command_timeout_ms(ctx, true);
    let remote_param = optional_param(request, "remote");
    let branch_param = optional_param(request, "branch");
    let target = resolve_push_target(
        ctx,
        root,
        timeout,
        remote_param.as_deref(),
        branch_param.as_deref(),
    )?;
    let confirm_target = format!("{} {}", target.remote, target.branch);
    require_confirm(request, &confirm_target, action)?;
    let mut argv: Vec<String> = vec!["push".to_string()];
    if target.set_upstream {
        argv.push("-u".to_string());
    }
    if force {
        argv.push("--force-with-lease".to_string());
    }
    argv.push("--end-of-options".to_string());
    argv.push(target.remote.clone());
    argv.push(target.branch.clone());
    let echo = echo_of(action, &argv);
    run_network(ctx, action, request, root, &argv)?;
    if force {
        Ok(finish(
            action,
            format!("force-pushed {confirm_target} (with lease)"),
            echo,
        ))
    } else {
        Ok(finish(action, format!("pushed {confirm_target}"), echo))
    }
}

fn push(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    push_inner(ctx, action, request, root, false)
}

fn push_force(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    push_inner(ctx, action, request, root, true)
}

fn pull(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let timeout = command_timeout_ms(ctx, true);
    let mode = optional_param(request, "mode");
    if let Some(m) = mode.as_deref() {
        if !matches!(m, "merge" | "rebase" | "ff-only") {
            return Err(GitError::Precondition(format!("invalid pull mode '{m}'")));
        }
    }
    let autostash = optional_bool_param(request, "autostash")?;
    if autostash && mode.as_deref() == Some("ff-only") {
        return Err(GitError::Precondition(
            "autostash cannot combine with ff-only pull".to_string(),
        ));
    }
    let remote_param = optional_param(request, "remote");
    if let Some(remote) = remote_param.as_deref() {
        validate_remote_name(remote)?;
    }
    let branch_param = optional_param(request, "branch");
    if let Some(branch) = branch_param.as_deref() {
        validate_branch_ref(branch)?;
    }
    let branch = match branch_param {
        Some(branch) => branch,
        None => current_branch_name(ctx, root, timeout)?,
    };
    let remote = match remote_param {
        Some(remote) => remote,
        None => upstream_short(ctx, root, timeout, &branch)
            .and_then(|upstream| {
                if upstream.contains('/') {
                    upstream.split('/').next().map(str::to_string)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| "origin".to_string()),
    };
    validate_remote_name(&remote)?;
    let mut argv: Vec<String> = vec!["pull".to_string()];
    match mode.as_deref() {
        Some("merge") => argv.push("--no-edit".to_string()),
        Some("rebase") => argv.push("--rebase".to_string()),
        Some("ff-only") => argv.push("--ff-only".to_string()),
        _ => {}
    }
    if autostash {
        argv.push("--autostash".to_string());
    }
    argv.push("--end-of-options".to_string());
    argv.push(remote.clone());
    argv.push(branch.clone());
    let echo = echo_of(action, &argv);
    run_network(ctx, action, request, root, &argv)?;
    Ok(finish(action, format!("pulled {remote} {branch}"), echo))
}

fn fetch(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let prune = optional_bool_param(request, "prune")?;
    let remote_param = optional_param(request, "remote");
    let mut argv: Vec<String> = vec!["fetch".to_string()];
    if prune {
        argv.push("--prune".to_string());
    }
    let label: String = match remote_param.as_deref() {
        None | Some("*") => {
            argv.push("--all".to_string());
            "all remotes".to_string()
        }
        Some(remote) => {
            validate_remote_name(remote)?;
            argv.push("--end-of-options".to_string());
            argv.push(remote.to_string());
            remote.to_string()
        }
    };
    let echo = echo_of(action, &argv);
    run_network(ctx, action, request, root, &argv)?;
    Ok(finish(action, format!("fetched {label}"), echo))
}

fn remote_add(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let name = param(request, "name")?;
    validate_remote_name(&name)?;
    let url = param(request, "url")?;
    if url.starts_with('-') || url.chars().any(|c| c.is_control()) {
        return Err(GitError::Precondition("invalid remote url".to_string()));
    }
    let argv = vec![
        "remote".to_string(),
        "add".to_string(),
        name.clone(),
        url.clone(),
    ];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(ctx, root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("added remote {name}"), echo))
}

fn remote_remove(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let name = param(request, "name")?;
    validate_remote_name(&name)?;
    require_confirm(request, &name, action)?;
    let argv = vec!["remote".to_string(), "remove".to_string(), name.clone()];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(ctx, root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("removed remote {name}"), echo))
}

fn remote_set_url(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let name = param(request, "name")?;
    validate_remote_name(&name)?;
    let url = param(request, "url")?;
    if url.starts_with('-') || url.chars().any(|c| c.is_control()) {
        return Err(GitError::Precondition("invalid remote url".to_string()));
    }
    let argv = vec![
        "remote".to_string(),
        "set-url".to_string(),
        name.clone(),
        url.clone(),
    ];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(ctx, root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("set url for {name}"), echo))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_failure_classifier_separates_categories() {
        assert_eq!(
            classify_network_failure(
                "fatal: Authentication failed for 'https://example.com/repo.git'"
            ),
            Some(NetworkErrorKind::Auth)
        );
        assert_eq!(
            classify_network_failure("git@host: Permission denied (publickey).\nfatal: Could not read from remote repository."),
            Some(NetworkErrorKind::Auth)
        );
        assert_eq!(
            classify_network_failure("@@@@@@@@\nHost key verification failed."),
            Some(NetworkErrorKind::HostKey)
        );
        assert_eq!(
            classify_network_failure(" ! [rejected] main -> main (non-fast-forward)"),
            Some(NetworkErrorKind::Rejected)
        );
        assert_eq!(
            classify_network_failure("fatal: unable to access 'https://example.com/': Could not resolve host: example.com"),
            Some(NetworkErrorKind::Network)
        );
        assert_eq!(classify_network_failure("fatal: bad revision 'abc'"), None);
    }
}
