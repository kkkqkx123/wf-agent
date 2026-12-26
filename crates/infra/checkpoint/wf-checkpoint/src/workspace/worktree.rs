use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use wf_types::workspace_collaboration::{SessionWorkspaceBinding, SessionWorkspaceMode};

/// Errors from worktree provisioning, cleanup or diff/promote operations.
#[derive(Debug, Clone, thiserror::Error)]
pub enum WorktreeError {
    #[error("workspace is not a git repository: {0}")]
    NotGitRepo(String),
    #[error("git repository has no HEAD commit: {0}")]
    NoHead(String),
    #[error("git command failed ({command}): {message}")]
    CommandFailed { command: String, message: String },
    #[error("invalid worktree path: {0}")]
    InvalidPath(String),
    #[error("worktree operation failed: {0}")]
    Io(String),
    #[error("worktree cleanup refused: {0}")]
    CleanupRefused(String),
}

/// Result of attempting to remove a session worktree.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum WorktreeCleanupOutcome {
    Removed { path: String },
    Retained { path: String, reason: String },
}

/// One changed file reported by `git status` in a worktree.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorktreeFileStatus {
    pub path: String,
    pub status: String,
}

/// Diff and commit summary of a worktree relative to its baseline.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorktreeDiffSummary {
    pub worktree_path: String,
    pub source_workspace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_commit: Option<String>,
    pub unpromoted_commits: usize,
    pub files: Vec<WorktreeFileStatus>,
    pub patch_bytes: usize,
}

/// Result of promoting a worktree patch onto a target workspace.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum WorktreePromoteOutcome {
    Applied {
        files: usize,
        patch_bytes: usize,
        promoted_tree: String,
    },
    NothingToApply,
}

fn git_output(repo: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|err| WorktreeError::Io(format!("cannot run git: {err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(WorktreeError::CommandFailed {
            command: format!("git {}", args.join(" ")),
            message: if stderr.is_empty() {
                format!("exit status {}", output.status)
            } else {
                stderr
            },
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn git_output_with_stdin(
    repo: &Path,
    args: &[&str],
    stdin: &[u8],
) -> Result<String, WorktreeError> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| WorktreeError::Io(format!("cannot run git: {err}")))?;
    if let Some(mut child_stdin) = child.stdin.take() {
        child_stdin
            .write_all(stdin)
            .map_err(|err| WorktreeError::Io(format!("cannot write git stdin: {err}")))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|err| WorktreeError::Io(format!("cannot wait for git: {err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(WorktreeError::CommandFailed {
            command: format!("git {}", args.join(" ")),
            message: if stderr.is_empty() {
                format!("exit status {}", output.status)
            } else {
                stderr
            },
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// Default management root for session worktrees: a per-user data directory
/// outside the source workspace, keyed by a digest of the workspace path.
pub fn default_worktree_root(source_workspace: &Path) -> PathBuf {
    let normalized = super::normalize_workspace_root(source_workspace);
    let digest = crate::sha256_hex(normalized.to_string_lossy().as_bytes());
    checkpoint_file::store_path::default_data_dir()
        .join("wf")
        .join("worktrees")
        .join(&digest[..16])
}

fn sanitize_session_component(session_id: &str) -> String {
    let cleaned: String = session_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .take(32)
        .collect();
    if cleaned.is_empty() {
        "session".to_string()
    } else {
        cleaned
    }
}

/// Create a detached Git worktree for an independent session.
pub fn create_session_worktree(
    source_workspace: &Path,
    management_root: Option<&Path>,
    session_id: &str,
    created_at: i64,
) -> Result<SessionWorkspaceBinding, WorktreeError> {
    let source = super::normalize_workspace_root(source_workspace);
    if !source.exists() {
        return Err(WorktreeError::InvalidPath(format!(
            "source workspace does not exist: {}",
            source.display()
        )));
    }
    let inside = git_output(&source, &["rev-parse", "--is-inside-work-tree"])
        .map_err(|_| WorktreeError::NotGitRepo(source.display().to_string()))?;
    if inside != "true" {
        return Err(WorktreeError::NotGitRepo(source.display().to_string()));
    }
    let repo_root = PathBuf::from(git_output(&source, &["rev-parse", "--show-toplevel"])?);
    let baseline = git_output(&repo_root, &["rev-parse", "HEAD"])
        .map_err(|_| WorktreeError::NoHead(repo_root.display().to_string()))?;
    if baseline.is_empty() {
        return Err(WorktreeError::NoHead(repo_root.display().to_string()));
    }
    let management = management_root
        .map(super::normalize_workspace_root)
        .unwrap_or_else(|| default_worktree_root(&source));
    if management.starts_with(&repo_root) {
        return Err(WorktreeError::InvalidPath(format!(
            "worktree management root {} must be outside the source repository {}",
            management.display(),
            repo_root.display()
        )));
    }
    super::ensure_private_dir(&management).map_err(|err| {
        WorktreeError::Io(format!("cannot create {}: {err}", management.display()))
    })?;
    let digest = crate::sha256_hex(format!("{session_id}:{created_at}").as_bytes());
    let target = management.join(format!(
        "wf-{}-{}",
        sanitize_session_component(session_id),
        &digest[..12]
    ));
    if target.exists() {
        return Err(WorktreeError::InvalidPath(format!(
            "worktree path already exists: {}",
            target.display()
        )));
    }
    let target_str = target.to_string_lossy().into_owned();
    let result = git_output(
        &repo_root,
        &[
            "worktree",
            "add",
            "--detach",
            target_str.as_str(),
            baseline.as_str(),
        ],
    );
    if let Err(err) = result {
        let _ = git_output(&repo_root, &["worktree", "remove", "--force", &target_str]);
        return Err(err);
    }
    let canonical_target = target.canonicalize().unwrap_or(target);
    Ok(SessionWorkspaceBinding {
        mode: SessionWorkspaceMode::Worktree,
        source_workspace: source.to_string_lossy().into_owned(),
        worktree_path: Some(canonical_target.to_string_lossy().into_owned()),
        baseline_commit: Some(baseline),
        promoted_tree: None,
        created_at,
    })
}

/// Remove a session worktree. Uncommitted or unpromoted changes cause the
/// worktree to be retained unless `force` is set.
pub fn cleanup_worktree(
    binding: &SessionWorkspaceBinding,
    force: bool,
) -> Result<WorktreeCleanupOutcome, WorktreeError> {
    let Some(worktree_path) = binding.worktree_path.as_deref() else {
        return Err(WorktreeError::InvalidPath(
            "session has no worktree path".to_string(),
        ));
    };
    let worktree = PathBuf::from(worktree_path);
    if !worktree.exists() {
        return Ok(WorktreeCleanupOutcome::Removed {
            path: worktree_path.to_string(),
        });
    }
    if !force {
        let status = git_output(&worktree, &["status", "--porcelain"])?;
        if !status.is_empty() {
            return Ok(WorktreeCleanupOutcome::Retained {
                path: worktree_path.to_string(),
                reason: "worktree has uncommitted changes".to_string(),
            });
        }
        if let Some(baseline) = binding.baseline_commit.as_deref() {
            let commits = git_output(
                &worktree,
                &["rev-list", "--count", "HEAD", &format!("^{baseline}")],
            );
            match commits {
                Ok(count) => {
                    if count.trim().parse::<usize>().unwrap_or(0) > 0 {
                        return Ok(WorktreeCleanupOutcome::Retained {
                            path: worktree_path.to_string(),
                            reason: "worktree has unpromoted commits".to_string(),
                        });
                    }
                }
                Err(err) => return Err(err),
            }
        }
    }
    let source = PathBuf::from(&binding.source_workspace);
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(worktree_path);
    git_output(&source, &args)?;
    Ok(WorktreeCleanupOutcome::Removed {
        path: worktree_path.to_string(),
    })
}

/// Produce a patch of all worktree changes relative to baseline: tracked
/// modifications/deletions, untracked files (respecting ignore rules) and
/// binary content. Uses a temporary index so the worktree's real index is
/// never touched.
pub fn worktree_diff_patch(binding: &SessionWorkspaceBinding) -> Result<String, WorktreeError> {
    let Some(worktree_path) = binding.worktree_path.as_deref() else {
        return Err(WorktreeError::InvalidPath(
            "session has no worktree path".to_string(),
        ));
    };
    let worktree = PathBuf::from(worktree_path);
    if !worktree.exists() {
        return Err(WorktreeError::InvalidPath(format!(
            "worktree does not exist: {worktree_path}"
        )));
    }
    let baseline = binding
        .promoted_tree
        .clone()
        .or_else(|| binding.baseline_commit.clone())
        .unwrap_or_else(|| "HEAD".to_string());
    let temp_index =
        std::env::temp_dir().join(format!("wf-worktree-index-{}", wf_common::generate_id()));
    let run_git = |args: &[&str]| -> Result<std::process::Output, WorktreeError> {
        Command::new("git")
            .arg("-C")
            .arg(&worktree)
            .env("GIT_INDEX_FILE", &temp_index)
            .arg("-c")
            .arg("core.quotepath=false")
            .args(args)
            .output()
            .map_err(|err| WorktreeError::Io(format!("cannot run git: {err}")))
    };
    let result = (|| -> Result<String, WorktreeError> {
        let read_tree = run_git(&["read-tree", baseline.as_str()])?;
        if !read_tree.status.success() {
            return Err(WorktreeError::CommandFailed {
                command: format!("git read-tree {baseline}"),
                message: String::from_utf8_lossy(&read_tree.stderr)
                    .trim()
                    .to_string(),
            });
        }
        let add = run_git(&["add", "-A"])?;
        if !add.status.success() {
            return Err(WorktreeError::CommandFailed {
                command: "git add -A".to_string(),
                message: String::from_utf8_lossy(&add.stderr).trim().to_string(),
            });
        }
        let diff = run_git(&[
            "diff",
            "--cached",
            "--binary",
            "--no-color",
            "--no-ext-diff",
            baseline.as_str(),
        ])?;
        if !diff.status.success() {
            return Err(WorktreeError::CommandFailed {
                command: "git diff --cached".to_string(),
                message: String::from_utf8_lossy(&diff.stderr).trim().to_string(),
            });
        }
        Ok(String::from_utf8_lossy(&diff.stdout).into_owned())
    })();
    let _ = std::fs::remove_file(&temp_index);
    result
}

/// Summarize changes in a worktree relative to its baseline.
pub fn worktree_status(
    binding: &SessionWorkspaceBinding,
) -> Result<WorktreeDiffSummary, WorktreeError> {
    let Some(worktree_path) = binding.worktree_path.as_deref() else {
        return Err(WorktreeError::InvalidPath(
            "session has no worktree path".to_string(),
        ));
    };
    let worktree = PathBuf::from(worktree_path);
    let baseline = binding
        .promoted_tree
        .clone()
        .or_else(|| binding.baseline_commit.clone())
        .unwrap_or_else(|| "HEAD".to_string());
    let files = worktree_changed_files(&worktree, &baseline)?;
    let unpromoted_commits = match binding.baseline_commit.as_deref() {
        Some(baseline) => git_output(
            &worktree,
            &["rev-list", "--count", "HEAD", &format!("^{baseline}")],
        )
        .ok()
        .and_then(|count| count.trim().parse::<usize>().ok())
        .unwrap_or(0),
        None => 0,
    };
    let patch = worktree_diff_patch(binding)?;
    Ok(WorktreeDiffSummary {
        worktree_path: worktree_path.to_string(),
        source_workspace: binding.source_workspace.clone(),
        baseline_commit: binding.baseline_commit.clone(),
        unpromoted_commits,
        files,
        patch_bytes: patch.len(),
    })
}

fn worktree_changed_files(
    worktree: &Path,
    baseline: &str,
) -> Result<Vec<WorktreeFileStatus>, WorktreeError> {
    let temp_index =
        std::env::temp_dir().join(format!("wf-worktree-status-{}", wf_common::generate_id()));
    let run_git = |args: &[&str]| -> Result<std::process::Output, WorktreeError> {
        Command::new("git")
            .arg("-C")
            .arg(worktree)
            .env("GIT_INDEX_FILE", &temp_index)
            .arg("-c")
            .arg("core.quotepath=false")
            .args(args)
            .output()
            .map_err(|err| WorktreeError::Io(format!("cannot run git: {err}")))
    };
    let result = (|| -> Result<Vec<WorktreeFileStatus>, WorktreeError> {
        let read_tree = run_git(&["read-tree", baseline])?;
        if !read_tree.status.success() {
            return Err(WorktreeError::CommandFailed {
                command: format!("git read-tree {baseline}"),
                message: String::from_utf8_lossy(&read_tree.stderr)
                    .trim()
                    .to_string(),
            });
        }
        let add = run_git(&["add", "-A"])?;
        if !add.status.success() {
            return Err(WorktreeError::CommandFailed {
                command: "git add -A".to_string(),
                message: String::from_utf8_lossy(&add.stderr).trim().to_string(),
            });
        }
        let diff = run_git(&["diff", "--cached", "--name-status", baseline])?;
        if !diff.status.success() {
            return Err(WorktreeError::CommandFailed {
                command: "git diff --cached --name-status".to_string(),
                message: String::from_utf8_lossy(&diff.stderr)
                    .trim()
                    .to_string(),
            });
        }
        let files = String::from_utf8_lossy(&diff.stdout)
            .lines()
            .filter_map(|line| {
                let mut parts = line.split('\t');
                let status = parts.next()?.chars().next()?.to_string();
                let path = parts.last()?.trim().to_string();
                Some(WorktreeFileStatus { status, path })
            })
            .collect();
        Ok(files)
    })();
    let _ = std::fs::remove_file(&temp_index);
    result
}

/// Apply the worktree patch to `target_workspace` using `git apply`. Refuses
/// to merge automatically when the target changed; callers surface the error.
pub fn promote_worktree_patch(
    binding: &SessionWorkspaceBinding,
    target_workspace: &Path,
) -> Result<WorktreePromoteOutcome, WorktreeError> {
    let patch = worktree_diff_patch(binding)?;
    if patch.trim().is_empty() {
        return Ok(WorktreePromoteOutcome::NothingToApply);
    }
    let files = patch
        .lines()
        .filter(|line| line.starts_with("diff --git "))
        .count();
    let target = super::normalize_workspace_root(target_workspace);
    git_output_with_stdin(
        &target,
        &["apply", "--binary", "--check", "-"],
        patch.as_bytes(),
    )?;
    git_output_with_stdin(&target, &["apply", "--binary", "-"], patch.as_bytes())?;
    let worktree = PathBuf::from(
        binding
            .worktree_path
            .as_deref()
            .ok_or_else(|| WorktreeError::InvalidPath("session has no worktree path".to_string()))?,
    );
    let tree_base = binding
        .promoted_tree
        .clone()
        .or_else(|| binding.baseline_commit.clone())
        .unwrap_or_else(|| "HEAD".to_string());
    let promoted_tree = worktree_content_tree(&worktree, &tree_base)?;

    Ok(WorktreePromoteOutcome::Applied {
        files,
        patch_bytes: patch.len(),
        promoted_tree,
    })
}

/// Write the current worktree content (working tree with ignore rules) into a
/// temporary index on top of `base_tree` and return the resulting tree id.
fn worktree_content_tree(worktree: &Path, base_tree: &str) -> Result<String, WorktreeError> {
    let temp_index =
        std::env::temp_dir().join(format!("wf-worktree-tree-{}", wf_common::generate_id()));
    let run_git = |args: &[&str]| -> Result<std::process::Output, WorktreeError> {
        Command::new("git")
            .arg("-C")
            .arg(worktree)
            .env("GIT_INDEX_FILE", &temp_index)
            .args(args)
            .output()
            .map_err(|err| WorktreeError::Io(format!("cannot run git: {err}")))
    };
    let result = (|| -> Result<String, WorktreeError> {
        let read_tree = run_git(&["read-tree", base_tree])?;
        if !read_tree.status.success() {
            return Err(WorktreeError::CommandFailed {
                command: format!("git read-tree {base_tree}"),
                message: String::from_utf8_lossy(&read_tree.stderr)
                    .trim()
                    .to_string(),
            });
        }
        let add = run_git(&["add", "-A"])?;
        if !add.status.success() {
            return Err(WorktreeError::CommandFailed {
                command: "git add -A".to_string(),
                message: String::from_utf8_lossy(&add.stderr).trim().to_string(),
            });
        }
        let write = run_git(&["write-tree"])?;
        if !write.status.success() {
            return Err(WorktreeError::CommandFailed {
                command: "git write-tree".to_string(),
                message: String::from_utf8_lossy(&write.stderr).trim().to_string(),
            });
        }
        Ok(String::from_utf8_lossy(&write.stdout).trim().to_string())
    })();
    let _ = std::fs::remove_file(&temp_index);
    result
}
