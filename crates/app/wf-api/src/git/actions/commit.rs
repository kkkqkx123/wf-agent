use crate::git::config::{command_timeout_ms, validate_repo_path};
use crate::git::runner::{run_git, run_git_with_env};
use crate::git::types::{GitError, GitResult};
use crate::infra::context::ApiContext;

use super::{
    echo_of, finish, param, parse_commit_list, require_confirm, validate_branch_name,
    validate_ref_token, ActionOutcome, ActionRequest,
};

pub fn handle(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> Option<GitResult<ActionOutcome>> {
    match action {
        "commit" | "commit.direct" => Some(commit(ctx, action, request, root)),
        "commit.amend" => Some(commit_amend(ctx, action, request, root)),
        "commit.amend-old" => Some(commit_amend_old(ctx, action, request, root)),
        "commit.fixup-create" => Some(commit_fixup_create(ctx, action, request, root)),
        "commit.autosquash" => Some(commit_autosquash(ctx, action, request, root)),
        "commit.revert" => Some(commit_revert(ctx, action, request, root)),
        "commit.revert-batch" => Some(commit_revert_batch(ctx, action, request, root)),
        "commit.cherry-pick" => Some(commit_cherry_pick(ctx, action, request, root)),
        "commit.cherry-pick-batch" => Some(commit_cherry_pick_batch(ctx, action, request, root)),
        "commit.file-checkout" => Some(commit_file_checkout(ctx, action, request, root)),
        "commit.file-discard" => Some(commit_file_discard(ctx, action, request, root)),
        "cherry-pick.continue" => Some(cherry_pick_continue(ctx, action, request, root)),
        "cherry-pick.abort" => Some(cherry_pick_abort(ctx, action, request, root)),
        "cherry-pick.skip" => Some(cherry_pick_skip(ctx, action, request, root)),
        "commit.to-branch" => Some(commit_to_branch(ctx, action, request, root)),
        "commit.to-tag" => Some(commit_to_tag(ctx, action, request, root)),
        "commit.reword" => Some(commit_reword(ctx, action, request, root)),
        "commit.squash" => Some(commit_squash(ctx, action, request, root)),
        "commit.fixup" => Some(commit_fixup(ctx, action, request, root)),
        "commit.drop" => Some(commit_drop(ctx, action, request, root)),
        "rebase.interactive" => Some(rebase_interactive(ctx, action, request, root)),
        _ => None,
    }
}

fn commit(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let message = param(request, "message")?;
    if message.len() > 4096 {
        return Err(GitError::Precondition("message too long".to_string()));
    }
    let argv = vec!["commit".to_string(), "-m".to_string(), message.clone()];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("committed: {message}"), echo))
}

fn short_commit(commit: &str) -> String {
    commit.chars().take(7).collect()
}

fn has_staged_changes(ctx: &ApiContext, root: &std::path::Path) -> GitResult<bool> {
    let out = run_git(
        root,
        &["diff", "--cached", "--name-only"],
        command_timeout_ms(ctx, false),
    )?;
    Ok(out.stdout.lines().any(|line| !line.trim().is_empty()))
}

fn write_script(path: &std::path::Path, body: &str) -> GitResult<()> {
    std::fs::write(path, body)
        .map_err(|e| GitError::Command(format!("failed to write script: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path) {
            let mut perms = meta.permissions();
            perms.set_mode(0o755);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
    Ok(())
}

fn commit_amend(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    require_confirm(request, "amend", action)?;
    let argv = vec![
        "commit".to_string(),
        "--amend".to_string(),
        "--no-edit".to_string(),
    ];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, "amended".to_string(), echo))
}

fn commit_amend_old(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let commit = param(request, "commit")?;
    validate_ref_token(&commit)?;
    require_confirm(request, &commit, action)?;
    if !has_staged_changes(ctx, root)? {
        return Err(GitError::Precondition(
            "nothing staged to amend".to_string(),
        ));
    }
    let timeout = command_timeout_ms(ctx, false);
    let fixup_target = format!("--fixup={commit}");
    run_git(root, &["commit", &fixup_target], timeout)?;
    let base = format!("{commit}^");
    let envs = [("GIT_SEQUENCE_EDITOR", "true"), ("GIT_EDITOR", "true")];
    run_git_with_env(
        root,
        &["rebase", "-i", "--autosquash", &base],
        timeout,
        &envs,
    )?;
    Ok(finish(
        action,
        format!("amended {}", short_commit(&commit)),
        format!("git commit --fixup {commit} && git rebase -i --autosquash {base}"),
    ))
}

fn commit_fixup_create(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let commit = param(request, "commit")?;
    validate_ref_token(&commit)?;
    if !has_staged_changes(ctx, root)? {
        return Err(GitError::Precondition(
            "nothing staged to create a fixup commit".to_string(),
        ));
    }
    let timeout = command_timeout_ms(ctx, false);
    let fixup_target = format!("--fixup={commit}");
    let argv = ["commit", &fixup_target];
    run_git(root, &argv, timeout)?;
    Ok(finish(
        action,
        format!("created fixup! for {}", short_commit(&commit)),
        format!("git commit --fixup {commit}"),
    ))
}

fn commit_autosquash(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let commit = param(request, "commit")?;
    validate_ref_token(&commit)?;
    require_confirm(request, &commit, action)?;
    let base = format!("{commit}^");
    let envs = [("GIT_SEQUENCE_EDITOR", "true"), ("GIT_EDITOR", "true")];
    run_git_with_env(
        root,
        &["rebase", "-i", "--autosquash", &base],
        command_timeout_ms(ctx, false),
        &envs,
    )?;
    Ok(finish(
        action,
        format!("autosquashed onto {}", short_commit(&commit)),
        format!("git rebase -i --autosquash {base}"),
    ))
}

fn commit_revert_batch(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let raw = param(request, "commits")?;
    let commits = parse_commit_list(&raw)?;
    let count = commits.len();
    let mut argv = vec!["revert".to_string(), "--no-edit".to_string()];
    argv.extend(commits);
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("reverted {count} commits"), echo))
}

fn commit_cherry_pick_batch(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let raw = param(request, "commits")?;
    let commits = parse_commit_list(&raw)?;
    let count = commits.len();
    let mut argv = vec!["cherry-pick".to_string()];
    argv.extend(commits);
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(
        action,
        format!("cherry-picked {count} commits"),
        echo,
    ))
}

fn commit_file_checkout(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let commit = param(request, "commit")?;
    validate_ref_token(&commit)?;
    let path = param(request, "path")?;
    validate_repo_path(root, &path)?;
    require_confirm(request, &path, action)?;
    let argv = ["checkout", &commit, "--", &path];
    run_git(root, &argv, command_timeout_ms(ctx, false))?;
    Ok(finish(
        action,
        format!("checked out {path} from {}", short_commit(&commit)),
        format!("git checkout {commit} -- {path}"),
    ))
}

fn commit_file_discard(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let commit = param(request, "commit")?;
    validate_ref_token(&commit)?;
    let path = param(request, "path")?;
    validate_repo_path(root, &path)?;
    require_confirm(request, &path, action)?;
    let timeout = command_timeout_ms(ctx, false);
    let parent = format!("{commit}^");
    let parent_sha = run_git(root, &["rev-parse", "--verify", &parent], timeout)?
        .stdout
        .trim()
        .to_string();
    if parent_sha.is_empty() {
        return Err(GitError::Precondition(
            "cannot discard changes from a root commit".to_string(),
        ));
    }
    let short = short_commit(&commit);
    let seq_path = std::env::temp_dir().join(format!("seq-discard-{}.sh", std::process::id()));
    let script = format!("#!/bin/sh\nsed -i \"/^pick {short}/s/^pick /edit /\" \"$1\"\n");
    write_script(&seq_path, &script)?;
    let seq_str = seq_path.to_string_lossy().to_string();
    let envs = [
        ("GIT_SEQUENCE_EDITOR", seq_str.as_str()),
        ("GIT_EDITOR", "true"),
    ];
    let result = run_git_with_env(root, &["rebase", "-i", &parent], timeout, &envs);
    let _ = std::fs::remove_file(&seq_path);
    result?;
    let restored = run_git(root, &["checkout", &parent_sha, "--", &path], timeout);
    if restored.is_err() {
        let removed = run_git(
            root,
            &["rm", "-f", "--ignore-unmatch", "--", &path],
            timeout,
        );
        if let Err(err) = removed {
            let _ = run_git(root, &["rebase", "--abort"], timeout);
            return Err(err);
        }
    }
    run_git_with_env(
        root,
        &["rebase", "--continue"],
        timeout,
        &[("GIT_EDITOR", "true")],
    )?;
    Ok(finish(
        action,
        format!("discarded {path} from {short}"),
        format!("git rebase -i {parent} (restore {path} from parent)"),
    ))
}

fn commit_revert(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let commit = param(request, "commit")?;
    let argv = vec![
        "revert".to_string(),
        "--no-edit".to_string(),
        commit.clone(),
    ];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("reverted {commit}"), echo))
}

fn commit_cherry_pick(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let commit = param(request, "commit")?;
    let argv = vec!["cherry-pick".to_string(), commit.clone()];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("cherry-picked {commit}"), echo))
}

fn cherry_pick_continue(
    ctx: &ApiContext,
    action: &str,
    _request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let argv = vec!["cherry-pick".to_string(), "--continue".to_string()];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, "cherry-pick continued".to_string(), echo))
}

fn cherry_pick_abort(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    require_confirm(request, "abort-cherry-pick", action)?;
    let argv = vec!["cherry-pick".to_string(), "--abort".to_string()];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, "cherry-pick aborted".to_string(), echo))
}

fn cherry_pick_skip(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    require_confirm(request, "skip-cherry-pick", action)?;
    let argv = vec!["cherry-pick".to_string(), "--skip".to_string()];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, "cherry-pick skipped".to_string(), echo))
}

fn commit_to_branch(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let commit = param(request, "commit")?;
    let branch = param(request, "branch")?;
    validate_branch_name(&branch)?;
    let argv = vec!["branch".to_string(), branch.clone(), commit.clone()];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("branch {branch} at {commit}"), echo))
}

fn commit_to_tag(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let commit = param(request, "commit")?;
    let tag = param(request, "tag")?;
    if tag.trim().is_empty() || tag.contains('\0') || tag.contains(' ') {
        return Err(GitError::Precondition("invalid tag".to_string()));
    }
    let argv = vec!["tag".to_string(), tag.clone(), commit.clone()];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("tagged {tag} at {commit}"), echo))
}

fn commit_reword(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let commit = param(request, "commit")?;
    let message = param(request, "message")?;
    require_confirm(request, &commit, action)?;
    let short = short_commit(&commit);
    let seq_script = format!(
        "#!/bin/sh\nsed -i \"/^pick {short}/s/^pick /reword /\" \"$1\"\n",
        short = short
    );
    let editor_script = format!(
        "#!/bin/sh\nprintf '%s\\n' '{}' > \"$1\"\n",
        message.replace('\'', "'\\''")
    );
    let seq_path = std::env::temp_dir().join(format!("seq-editor-{}.sh", std::process::id()));
    let editor_path = std::env::temp_dir().join(format!("msg-editor-{}.sh", std::process::id()));
    std::fs::write(&seq_path, &seq_script)
        .map_err(|e| GitError::Command(format!("failed to write seq editor: {e}")))?;
    std::fs::write(&editor_path, &editor_script)
        .map_err(|e| GitError::Command(format!("failed to write msg editor: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&seq_path, &editor_path] {
            if let Ok(m) = std::fs::metadata(p) {
                let mut perms = m.permissions();
                perms.set_mode(0o755);
                let _ = std::fs::set_permissions(p, perms);
            }
        }
    }
    let base = format!("{commit}^");
    let envs = [
        ("GIT_SEQUENCE_EDITOR", seq_path.to_str().unwrap_or("true")),
        ("GIT_EDITOR", editor_path.to_str().unwrap_or("true")),
    ];
    let result = run_git_with_env(
        root,
        &["rebase", "-i", &base],
        command_timeout_ms(ctx, false),
        &envs,
    );
    let _ = std::fs::remove_file(&seq_path);
    let _ = std::fs::remove_file(&editor_path);
    result?;
    Ok(finish(
        action,
        format!("reworded {commit}"),
        format!("git rebase -i {base}"),
    ))
}

fn commit_squash(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let base = param(request, "base")?;
    require_confirm(request, &base, action)?;
    let head_msg = run_git(
        root,
        &["log", "-1", "--format=%s", "HEAD"],
        command_timeout_ms(ctx, false),
    )?
    .stdout
    .trim()
    .to_string();
    let argv = ["reset".to_string(), "--soft".to_string(), base.clone()];
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    let argv = ["commit".to_string(), "-m".to_string(), head_msg];
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(
        action,
        format!("squashed onto {base}"),
        format!("git reset --soft {base} && git commit"),
    ))
}

fn commit_fixup(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let commit = param(request, "commit")?;
    require_confirm(request, &commit, action)?;
    let short = short_commit(&commit);
    let seq_script = format!(
        "#!/bin/sh\nsed -i \"/^pick {short}/s/^pick /fixup /\" \"$1\"\n",
        short = short
    );
    let seq_path = std::env::temp_dir().join(format!("seq-editor-{}.sh", std::process::id()));
    std::fs::write(&seq_path, &seq_script)
        .map_err(|e| GitError::Command(format!("failed to write seq editor: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(m) = std::fs::metadata(&seq_path) {
            let mut perms = m.permissions();
            perms.set_mode(0o755);
            let _ = std::fs::set_permissions(&seq_path, perms);
        }
    }
    let base = format!("{commit}^");
    let envs = [("GIT_SEQUENCE_EDITOR", seq_path.to_str().unwrap_or("true"))];
    let result = run_git_with_env(
        root,
        &["rebase", "-i", &base],
        command_timeout_ms(ctx, false),
        &envs,
    );
    let _ = std::fs::remove_file(&seq_path);
    result?;
    Ok(finish(
        action,
        format!("fixup {commit}"),
        format!("git rebase -i {base}"),
    ))
}

fn commit_drop(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let commit = param(request, "commit")?;
    require_confirm(request, &commit, action)?;
    let parent = format!("{commit}^");
    let argv = vec![
        "rebase".to_string(),
        "--onto".to_string(),
        parent.clone(),
        commit.clone(),
    ];
    let echo = echo_of(action, &argv);
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_git(root, &refs, command_timeout_ms(ctx, false))?;
    Ok(finish(action, format!("dropped {commit}"), echo))
}

/// Interactive rebase from a client-edited todo list. The frontend sends
/// the base plus ordered rows; the backend rewrites the whole todo file
/// through a generated sequence editor and runs `rebase -i`. Only the
/// fixed command set is accepted and every commit token is restricted to
/// ref-safe characters so the generated shell stays inert.
fn rebase_interactive(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &std::path::Path,
) -> GitResult<ActionOutcome> {
    let base = param(request, "base")?;
    // The sentinel selects a root rebase for short histories that have no
    // parent commit to name as the base. It travels as one argv element.
    let from_root = base == "ROOT";
    if !from_root
        && (base.is_empty()
            || base.len() > 256
            || base.contains([' ', '\'', '"', ';', '&', '|', '$', '`', '\\']))
    {
        return Err(GitError::Precondition("invalid rebase base".to_string()));
    }
    require_confirm(request, &base, action)?;
    let todo_raw = param(request, "todo")?;
    let rows: Vec<serde_json::Value> = serde_json::from_str(&todo_raw)
        .map_err(|_| GitError::Precondition("todo must be a JSON array".to_string()))?;
    if rows.is_empty() || rows.len() > 256 {
        return Err(GitError::Precondition(
            "todo must hold 1..=256 rows".to_string(),
        ));
    }
    const COMMANDS: &[&str] = &["pick", "reword", "edit", "squash", "fixup", "drop"];
    let mut lines: Vec<String> = Vec::with_capacity(rows.len());
    let mut rewords = 0;
    for row in &rows {
        let command = row.get("command").and_then(|v| v.as_str()).unwrap_or("");
        let commit = row.get("commit").and_then(|v| v.as_str()).unwrap_or("");
        if !COMMANDS.contains(&command) {
            return Err(GitError::Precondition(format!(
                "unsupported todo command '{command}'"
            )));
        }
        if commit.is_empty()
            || commit.len() > 128
            || !commit
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "^~_-./".contains(c))
        {
            return Err(GitError::Precondition(format!(
                "invalid todo commit '{commit}'"
            )));
        }
        if command == "reword" {
            rewords += 1;
        }
        lines.push(format!("{command} {commit}"));
    }
    let quoted: Vec<String> = lines
        .iter()
        .map(|line| format!("'{}'", line.replace('\'', "'\\''")))
        .collect();
    let seq_script = format!("#!/bin/sh\nprintf '%s\\n' {} > \"$1\"\n", quoted.join(" "));
    let message = super::optional_param(request, "message").unwrap_or_default();
    let editor_script = if rewords == 1 && !message.is_empty() {
        Some(format!(
            "#!/bin/sh\nprintf '%s\\n' '{}' > \"$1\"\n",
            message.replace('\'', "'\\''")
        ))
    } else if rewords > 1 && !message.is_empty() {
        return Err(GitError::Precondition(
            "message applies to a single reword row only".to_string(),
        ));
    } else {
        None
    };
    let seq_path = std::env::temp_dir().join(format!("seq-editor-{}.sh", std::process::id()));
    std::fs::write(&seq_path, &seq_script)
        .map_err(|e| GitError::Command(format!("failed to write seq editor: {e}")))?;
    let editor_path = std::env::temp_dir().join(format!("msg-editor-{}.sh", std::process::id()));
    if let Some(script) = &editor_script {
        std::fs::write(&editor_path, script)
            .map_err(|e| GitError::Command(format!("failed to write msg editor: {e}")))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&seq_path, &editor_path] {
            if let Ok(m) = std::fs::metadata(p) {
                let mut perms = m.permissions();
                perms.set_mode(0o755);
                let _ = std::fs::set_permissions(p, perms);
            }
        }
    }
    let envs = if editor_script.is_some() {
        vec![
            ("GIT_SEQUENCE_EDITOR", seq_path.to_str().unwrap_or("true")),
            ("GIT_EDITOR", editor_path.to_str().unwrap_or("true")),
        ]
    } else {
        vec![("GIT_SEQUENCE_EDITOR", seq_path.to_str().unwrap_or("true"))]
    };
    let result = if from_root {
        run_git_with_env(
            root,
            &["rebase", "-i", "--root"],
            command_timeout_ms(ctx, false),
            &envs,
        )
    } else {
        run_git_with_env(
            root,
            &["rebase", "-i", &base],
            command_timeout_ms(ctx, false),
            &envs,
        )
    };
    let _ = std::fs::remove_file(&seq_path);
    let _ = std::fs::remove_file(&editor_path);
    result?;
    Ok(finish(
        action,
        format!("rebased {base} interactively ({} steps)", lines.len()),
        format!("git rebase -i {base}"),
    ))
}
