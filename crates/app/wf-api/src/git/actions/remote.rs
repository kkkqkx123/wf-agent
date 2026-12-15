use crate::git::config::command_timeout_ms;
use crate::git::runner::{run_git, run_git_streaming};
use crate::git::types::{GitError, GitResult};
use crate::infra::context::ApiContext;
use wf_types::events::{BaseEvent, EventType};

use super::{
    echo_of, finish, optional_param, param, require_confirm, ActionOutcome, ActionRequest,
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
            let outcome = run_git_streaming(root, &refs, timeout, &|line| {
                publish_progress(ctx, action, &key, line, false);
            });
            publish_progress(ctx, action, &key, "", true);
            outcome.map(|_| ())
        }
        None => {
            let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
            run_git(root, &refs, timeout).map(|_| ())
        }
    }
}

fn push(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let remote = optional_param(request, "remote").unwrap_or_else(|| "origin".to_string());
    let branch = optional_param(request, "branch").unwrap_or_default();
    let target = if branch.is_empty() {
        remote.clone()
    } else {
        format!("{remote} {branch}")
    };
    require_confirm(request, &target, action)?;
    let mut argv = vec!["push".to_string(), remote.clone()];
    if !branch.is_empty() {
        argv.push(branch.clone());
    }
    let echo = echo_of(action, &argv);
    run_network(ctx, action, request, root, &argv)?;
    Ok(finish(action, format!("pushed {target}"), echo))
}

fn push_force(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let remote = optional_param(request, "remote").unwrap_or_else(|| "origin".to_string());
    let branch = optional_param(request, "branch").unwrap_or_default();
    let target = if branch.is_empty() {
        remote.clone()
    } else {
        format!("{remote} {branch}")
    };
    require_confirm(request, &target, action)?;
    let mut argv = vec![
        "push".to_string(),
        "--force-with-lease".to_string(),
        remote.clone(),
    ];
    if !branch.is_empty() {
        argv.push(branch.clone());
    }
    let echo = echo_of(action, &argv);
    run_network(ctx, action, request, root, &argv)?;
    Ok(finish(
        action,
        format!("force-pushed {target} (with lease)"),
        echo,
    ))
}

fn pull(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let remote = optional_param(request, "remote").unwrap_or_else(|| "origin".to_string());
    let branch = optional_param(request, "branch").unwrap_or_default();
    let mut argv = vec!["pull".to_string(), "--ff-only".to_string(), remote.clone()];
    if !branch.is_empty() {
        argv.push(branch.clone());
    }
    let echo = echo_of(action, &argv);
    run_network(ctx, action, request, root, &argv)?;
    Ok(finish(action, "pulled".to_string(), echo))
}

fn fetch(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let remote = optional_param(request, "remote").unwrap_or_else(|| "origin".to_string());
    let argv = vec!["fetch".to_string(), remote.clone()];
    let echo = echo_of(action, &argv);
    run_network(ctx, action, request, root, &argv)?;
    Ok(finish(action, format!("fetched {remote}"), echo))
}

fn remote_add(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let name = param(request, "name")?;
    let url = param(request, "url")?;
    if name.is_empty() || name.contains(' ') || name.contains('\0') {
        return Err(GitError::Precondition("invalid remote name".to_string()));
    }
    let argv = vec![
        "remote".to_string(),
        "add".to_string(),
        name.clone(),
        url.clone(),
    ];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("added remote {name}"), echo))
}

fn remote_remove(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let name = param(request, "name")?;
    require_confirm(request, &name, action)?;
    let argv = vec!["remote".to_string(), "remove".to_string(), name.clone()];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("removed remote {name}"), echo))
}

fn remote_set_url(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let name = param(request, "name")?;
    let url = param(request, "url")?;
    let argv = vec![
        "remote".to_string(),
        "set-url".to_string(),
        name.clone(),
        url.clone(),
    ];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("set url for {name}"), echo))
}
