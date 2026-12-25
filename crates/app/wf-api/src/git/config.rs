use std::path::{Path, PathBuf};

use wf_types::config::user_git::UserGitConfig;

use super::types::{GitError, GitResult};
use crate::infra::context::ApiContext;

pub fn git_config(ctx: &ApiContext) -> GitResult<UserGitConfig> {
    ctx.user_git_config()
        .cloned()
        .filter(|c| c.enabled)
        .ok_or(GitError::NotEnabled)
}

/// Git executable used for every git invocation. An empty or missing
/// configured path falls back to PATH lookup for `git`.
pub fn git_program(ctx: &ApiContext) -> String {
    ctx.user_git_config()
        .and_then(|c| c.git_program.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("git")
        .to_string()
}

pub fn repo_root(ctx: &ApiContext) -> GitResult<PathBuf> {
    repo_root_for(ctx, None)
}

/// Validate the request directory shared by every git entry point: the
/// directory comes from the validated request scope, must be absolute
/// and existing, and the domain kill-switch applies. A missing
/// directory is a request error, never a silent fallback.
pub(crate) fn validated_request_dir(ctx: &ApiContext, dir: Option<&Path>) -> GitResult<PathBuf> {
    let Some(dir) = dir else {
        return Err(GitError::Precondition(
            "request directory is required".to_string(),
        ));
    };
    let enabled = ctx
        .user_git_config()
        .map(|config| config.enabled)
        .unwrap_or(false);
    if !enabled {
        return Err(GitError::NotEnabled);
    }
    if !dir.is_absolute() {
        return Err(GitError::PathEscape(
            "request directory must be absolute".to_string(),
        ));
    }
    if !dir.is_dir() {
        return Err(GitError::NotInitialized(format!(
            "no git repository at {}",
            dir.display()
        )));
    }
    Ok(dir.to_path_buf())
}

/// Whether a directory is a repository root: it carries a `.git` entry
/// (directory for a normal repository, file for linked worktrees and
/// submodules) or has the bare-repository layout.
pub(crate) fn is_repo_dir(path: &Path) -> bool {
    if path.join(".git").exists() {
        return true;
    }
    path.join("HEAD").is_file() && path.join("objects").is_dir() && path.join("refs").is_dir()
}

/// Nearest enclosing repository root at or above `dir`. The walk stops
/// after checking `boundary` when one is configured, so a configured
/// workspace root is never escaped upward.
pub(crate) fn find_repo_root(dir: &Path, boundary: Option<&Path>) -> Option<PathBuf> {
    for ancestor in dir.ancestors() {
        if is_repo_dir(ancestor) {
            return Some(ancestor.to_path_buf());
        }
        if Some(ancestor) == boundary {
            break;
        }
    }
    None
}

/// Whether `rel_path` (repository-relative) points at or below a nested
/// repository root. The repository root itself is never nested.
pub(crate) fn is_nested_repo_path(root: &Path, rel_path: &str) -> bool {
    let components: Vec<&str> = rel_path
        .split('/')
        .filter(|component| !component.is_empty() && *component != ".")
        .collect();
    for len in 1..=components.len() {
        let prefix = components[..len].join("/");
        if is_repo_dir(&root.join(&prefix)) {
            return true;
        }
    }
    false
}

/// Resolve the repository root for a request directory by walking
/// upward to the nearest enclosing repository, so any subdirectory of
/// a working tree is a usable request directory. When no enclosing
/// repository exists the typed not-initialized error names the
/// requested directory.
pub fn repo_root_for(ctx: &ApiContext, dir: Option<&Path>) -> GitResult<PathBuf> {
    let dir = validated_request_dir(ctx, dir)?;
    let boundary = ctx
        .user_git_config()
        .and_then(|config| config.repo_root.as_deref())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    find_repo_root(&dir, boundary.as_deref()).ok_or_else(|| {
        GitError::NotInitialized(format!(
            "no git repository at {} or any parent directory",
            dir.display()
        ))
    })
}

pub fn command_timeout_ms(ctx: &ApiContext, remote: bool) -> u64 {
    match ctx.user_git_config() {
        Some(c) if remote => c.remote_timeout_ms,
        Some(c) => c.command_timeout_ms,
        None => {
            if remote {
                120_000
            } else {
                30_000
            }
        }
    }
}

pub fn validate_repo_path(root: &Path, path: &str) -> GitResult<PathBuf> {
    if path.is_empty() || path.len() > 1024 {
        return Err(GitError::PathEscape(
            "path must be 1..=1024 chars".to_string(),
        ));
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Err(GitError::PathEscape(
            "absolute paths are rejected".to_string(),
        ));
    }
    for component in path.split('/') {
        if component == ".." {
            tracing::warn!(path = %path, "user git path rejected: escape");
            return Err(GitError::PathEscape(format!(
                "path escapes the repository: {path}"
            )));
        }
    }
    if path.contains('\\') || path.contains('\0') {
        return Err(GitError::PathEscape(
            "path contains illegal characters".to_string(),
        ));
    }
    let joined = root.join(path);
    let normalized = normalize_join(root, &joined);
    if !normalized.starts_with(root) {
        tracing::warn!(path = %path, "user git path rejected: outside root");
        return Err(GitError::PathEscape(format!(
            "path escapes the repository: {path}"
        )));
    }
    Ok(normalized)
}

pub(crate) fn normalize_join(root: &Path, joined: &Path) -> PathBuf {
    let mut out = PathBuf::from(root);
    if let Ok(rel) = joined.strip_prefix(root) {
        for component in rel.components() {
            match component {
                std::path::Component::ParentDir => {
                    out.pop();
                }
                std::path::Component::CurDir => {}
                other => out.push(other.as_os_str()),
            }
        }
    }
    out
}

/// Shared shape check for revision and branch tokens that travel as a
/// single argv element. The character whitelist plus structural rules
/// reject option injection (leading dash), range syntax (`..`),
/// refspec colons, reflog expressions (`@{`), and glob characters, so
/// callers can pass the token verbatim. Ancestry suffixes (`~`, `^`)
/// are accepted only for revision tokens.
fn validate_ref_shape(raw: &str, allow_ancestry: bool, label: &str) -> GitResult<()> {
    let invalid = || GitError::Precondition(format!("invalid {label} '{raw}'"));
    if raw.is_empty() || raw.len() > 256 || raw.starts_with('-') {
        return Err(invalid());
    }
    if raw.contains("..")
        || raw.contains("@{")
        || raw.contains("//")
        || raw.ends_with('/')
        || raw.ends_with('.')
    {
        return Err(invalid());
    }
    let allowed = |c: char| {
        c.is_alphanumeric() || "-_./".contains(c) || (allow_ancestry && (c == '~' || c == '^'))
    };
    if !raw.chars().all(allowed) {
        return Err(invalid());
    }
    for component in raw.split('/') {
        if component.is_empty() || component.starts_with('.') || component.ends_with(".lock") {
            return Err(invalid());
        }
    }
    Ok(())
}

/// Validate a revision expression (`main`, `HEAD~2`, a full oid, ...).
pub(crate) fn validate_revision_token(raw: &str) -> GitResult<()> {
    validate_ref_shape(raw, true, "git revision")
}

/// Validate a branch name or remote-tracking branch reference.
pub(crate) fn validate_branch_ref(raw: &str) -> GitResult<()> {
    validate_ref_shape(raw, false, "branch ref")
}

/// Validate a remote name.
pub(crate) fn validate_remote_name(raw: &str) -> GitResult<()> {
    validate_ref_shape(raw, false, "remote name")
}

/// Validate one pathspec for history filtering. Wildcards are allowed
/// so callers can filter by glob, but pathspec magic (`:(...)`,
/// root anchors) and escapes are not: a pathspec here names files in
/// this repository only.
pub(crate) fn validate_pathspec(raw: &str) -> GitResult<()> {
    let invalid = || GitError::Precondition(format!("invalid pathspec '{raw}'"));
    if raw.is_empty() || raw.len() > 1024 {
        return Err(invalid());
    }
    if raw.starts_with('/')
        || raw.contains('\\')
        || raw.contains('\0')
        || raw.contains(':')
        || raw.chars().any(|c| c.is_control())
    {
        return Err(invalid());
    }
    for component in raw.split('/') {
        if component == ".." {
            return Err(invalid());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_path_rejects_escape_and_absolute() {
        let root = Path::new("/repo");
        assert!(validate_repo_path(root, "src/main.rs").is_ok());
        assert!(validate_repo_path(root, "").is_err());
        assert!(validate_repo_path(root, "/etc/passwd").is_err());
        assert!(validate_repo_path(root, "../secret").is_err());
        assert!(validate_repo_path(root, "a/../../b").is_err());
        assert!(validate_repo_path(root, "a\\b").is_err());
    }

    #[test]
    fn revision_token_accepts_refs_and_rejects_injection_shapes() {
        for ok in [
            "main",
            "origin/main",
            "HEAD~2",
            "v1.2.3",
            "abc1234",
            "feat/x-y_z",
        ] {
            assert!(validate_revision_token(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-n",
            "--upload-pack=x",
            "a..b",
            "a:b",
            "a b",
            "a@{1}",
            "a//b",
            "a/",
            "a.",
            ".hidden",
            "a.lock",
            "a;b",
            "a|b",
            "a$b",
            "a*b",
        ] {
            assert!(validate_revision_token(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn branch_ref_rejects_ancestry_and_ranges() {
        assert!(validate_branch_ref("origin/main").is_ok());
        assert!(validate_branch_ref("HEAD~1").is_err());
        assert!(validate_branch_ref("a..b").is_err());
        assert!(validate_remote_name("origin").is_ok());
        assert!(validate_remote_name("-evil").is_err());
        assert!(validate_remote_name("").is_err());
    }

    #[test]
    fn pathspec_allows_globs_and_rejects_magic() {
        assert!(validate_pathspec("src/*.rs").is_ok());
        assert!(validate_pathspec("dir with space/f.txt").is_ok());
        assert!(validate_pathspec(":(exclude)src").is_err());
        assert!(validate_pathspec("../x").is_err());
        assert!(validate_pathspec("/abs").is_err());
        assert!(validate_pathspec("a:b").is_err());
    }

    #[test]
    fn find_repo_root_walks_upward_and_stops_at_boundary() {
        let base = std::env::temp_dir().join(format!("wf-git-root-test-{}", std::process::id()));
        let nested = base.join("a/b/c");
        std::fs::create_dir_all(&nested).expect("create nested dirs");
        std::fs::create_dir_all(base.join(".git")).expect("create .git dir");
        let found = find_repo_root(&nested, None);
        assert_eq!(found.as_deref(), Some(base.as_path()));
        let bounded = find_repo_root(&nested, Some(base.join("a").as_path()));
        assert_eq!(bounded, None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn nested_path_detection_ignores_the_root_itself() {
        let base = std::env::temp_dir().join(format!("wf-git-nested-test-{}", std::process::id()));
        std::fs::create_dir_all(base.join("sub")).expect("create dirs");
        std::fs::create_dir_all(base.join("sub/.git")).expect("create nested .git");
        assert!(is_nested_repo_path(&base, "sub/file.rs"));
        assert!(is_nested_repo_path(&base, "sub"));
        assert!(!is_nested_repo_path(&base, "src/main.rs"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
