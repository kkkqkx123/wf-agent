use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DangerLevel {
    Readonly,
    Recoverable,
    Destructive,
    HistoryRewrite,
}

impl DangerLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Readonly => "readonly",
            Self::Recoverable => "recoverable",
            Self::Destructive => "destructive",
            Self::HistoryRewrite => "history_rewrite",
        }
    }
}

/// The in-progress operation a repository is stopped in, derived from the
/// marker files under the git directory. `none` is the ordinary state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationState {
    None,
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OperationInfo {
    pub state: OperationState,
    /// 1-based index of the step being applied during a rebase.
    pub rebase_current: Option<u32>,
    /// Total rebase steps (applied plus remaining).
    pub rebase_total: Option<u32>,
    /// Draft commit message (merge message with comment lines stripped)
    /// while a merge is in progress.
    pub message_draft: Option<String>,
}

impl OperationInfo {
    pub fn none() -> Self {
        Self {
            state: OperationState::None,
            rebase_current: None,
            rebase_total: None,
            message_draft: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RepoMeta {
    pub name: String,
    pub root: String,
    /// Shared git directory for this worktree's repository; worktrees of
    /// the same repository report the same path.
    pub git_common_dir: String,
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub head: String,
    pub bare: bool,
    pub operation: OperationInfo,
    /// Configured author email (`user.email`, falling back to the git
    /// author identity). `None` when git has no identity configured.
    pub user_email: Option<String>,
    /// True when the upstream remote-tracking ref's reflog shows a history
    /// rewrite (the previous tip is not an ancestor of the current tip).
    pub upstream_rewritten: bool,
    /// Repository trust state derived from the executable configuration and
    /// hooks fingerprint.
    pub trust: GitTrustView,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusView {
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub staged: usize,
    pub unstaged: usize,
    pub untracked: usize,
    pub conflicted: usize,
    pub operation: OperationInfo,
    /// Conflicted paths whose worktree content still holds conflict
    /// markers. Committing stays blocked while this is non-empty.
    pub unresolved_conflicts: Vec<String>,
    /// Conflicted paths that were not scanned (too large, binary, or
    /// unreadable), so clients can tell "no markers" from "not checked".
    pub conflict_scan_skipped: Vec<String>,
}

/// One changed path. `staged`/`unstaged` are the raw index/worktree
/// status letters (`.` clean, `?` untracked, `U` unmerged); clients
/// derive display grouping from them directly.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileEntry {
    pub path: String,
    pub staged: String,
    pub unstaged: String,
    pub renamed_from: Option<String>,
}

/// Changed paths partitioned against nested repositories: roots of
/// repositories nested inside this one are reported separately so their
/// files never surface as ordinary untracked entries of the outer repo.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FileListView {
    pub files: Vec<FileEntry>,
    pub nested_roots: Vec<String>,
}

/// Per-path line delta. A `None` counter means git reported the file as
/// binary or the size cap skipped counting; it is never a silent zero.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LineCountEntry {
    pub path: String,
    pub staged_additions: Option<u64>,
    pub staged_deletions: Option<u64>,
    pub unstaged_additions: Option<u64>,
    pub unstaged_deletions: Option<u64>,
    pub binary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DiffHunk {
    pub header: String,
    pub lines: Vec<String>,
}

/// Maximum rendered diff lines per file; longer diffs are cut with
/// `truncated: true`. The file-checkpoint diffs share the same cap, so
/// both surfaces keep one contract.
pub const MAX_DIFF_LINES: usize = 400;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DiffFileView {
    pub path: String,
    /// `added` | `modified` | `deleted`, derived from the `---`/`+++`
    /// headers (`modified` when the headers are inconclusive).
    pub kind: String,
    pub hunks: Vec<DiffHunk>,
    pub additions: usize,
    pub deletions: usize,
    /// True when git reports binary content (no hunks rendered).
    pub binary: bool,
    /// True when hunk lines were cut at the render cap.
    pub truncated: bool,
}

/// Refs pointing at a commit, classified by membership in the real ref
/// sets so local branches containing slashes stay distinguishable from
/// remote-tracking branches.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CommitRefs {
    /// HEAD points at this commit (attached or detached).
    pub head: bool,
    /// Local branch HEAD is attached to, when it is one of the refs here.
    pub head_branch: Option<String>,
    pub local_branches: Vec<String>,
    pub remote_branches: Vec<String>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CommitEntry {
    pub id: String,
    pub short_id: String,
    pub author: String,
    pub email: String,
    pub author_timestamp: i64,
    pub committer_name: String,
    pub committer_email: String,
    /// Committer timestamp; differs from the author timestamp on cherry
    /// picks, rebases, and other rewritten commits.
    pub committer_timestamp: i64,
    pub subject: String,
    pub body: String,
    /// Real parents from the object graph.
    pub parents: Vec<String>,
    /// Parents to draw graph edges to. Equals `parents` in full-history
    /// queries; under a path filter, the nearest in-result ancestors
    /// that touched the filtered paths.
    pub display_parents: Vec<String>,
    pub refs: CommitRefs,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CommitFileEntry {
    pub path: String,
    pub status: String,
    pub renamed_from: Option<String>,
    /// Added lines versus the parent commit; `None` for binary files.
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    pub binary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BlameLine {
    pub commit: String,
    pub short_commit: String,
    pub author: String,
    pub author_email: String,
    pub timestamp: i64,
    /// Subject line of the attributing commit; for lines that exist only
    /// in supplied unsaved contents this describes the working copy.
    pub summary: String,
    pub line_no: u32,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BranchEntry {
    pub name: String,
    pub current: bool,
    /// True for remote-tracking branches (`refs/remotes/...`).
    pub remote: bool,
    pub upstream: Option<String>,
    /// Upstream is configured but its ref no longer exists.
    pub upstream_gone: bool,
    /// Ahead/behind counts relative to this branch's own upstream.
    pub ahead: u32,
    pub behind: u32,
    pub commit: String,
    pub timestamp: i64,
    pub subject: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RemoteEntry {
    pub name: String,
    pub url: String,
    pub branches: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TagEntry {
    pub name: String,
    pub commit: String,
    pub timestamp: i64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StashEntry {
    pub index: usize,
    /// Full stash commit oid. Stash indexes drift as entries are added
    /// or dropped, so this oid is the stable locator for one entry.
    pub id: String,
    pub name: String,
    /// Branch the stash was created on, empty when not recoverable.
    pub branch: String,
    pub timestamp: i64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SubmoduleEntry {
    pub path: String,
    pub commit: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorktreeEntry {
    pub path: String,
    pub branch: String,
    pub commit: String,
    pub bare: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReflogEntry {
    pub id: String,
    pub short_id: String,
    pub selector: String,
    pub message: String,
    pub timestamp: i64,
}

/// One recent commit author, deduplicated by email.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AuthorEntry {
    pub name: String,
    pub email: String,
    pub last_timestamp: i64,
}

/// Low-frequency reference data assembled in one pass. A section that
/// failed reports its error under its key in `errors` and serves its
/// empty default instead of failing the whole summary.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RefsSummary {
    pub branches: Vec<BranchEntry>,
    pub tags: Vec<TagEntry>,
    pub remotes: Vec<RemoteEntry>,
    pub stash: Vec<StashEntry>,
    pub worktrees: Vec<WorktreeEntry>,
    /// Recently checked-out branch names, most recent first.
    pub recent_branches: Vec<String>,
    pub recent_authors: Vec<AuthorEntry>,
    /// Subjects of commits authored by the configured user identity,
    /// newest first. Includes commits made outside this tool.
    pub my_messages: Vec<String>,
    /// Commit message template text, when the repository configures one.
    pub message_template: Option<String>,
    pub errors: std::collections::BTreeMap<String, String>,
}

/// Result of repository discovery from a request directory: the nearest
/// enclosing repository root (if any) plus every repository root found
/// scanning downward within the depth cap.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DiscoverView {
    pub current_root: Option<String>,
    pub roots: Vec<String>,
}

/// Full file content at one revision for diff left sides.
/// `rev` echoes the normalized revision (`HEAD` default, `:staged` for the
/// index). `exists` is false when the path has no blob at that revision
/// (added files); callers then fall back to hunk-only rendering.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GitFileView {
    pub path: String,
    pub rev: String,
    pub content: String,
    /// Base64 payload for small image binaries so the diff view can render
    /// both sides side by side; absent for text, oversized and non-image blobs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_base64: Option<String>,
    pub size: u64,
    pub truncated: bool,
    pub is_binary: bool,
    pub exists: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Fingerprint {
    pub status_hash: String,
    pub head: String,
    pub branch_summary: String,
}

/// One repository configuration or hook entry that can execute commands
/// when git runs inside the repository.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RiskItem {
    pub kind: String,
    pub key: String,
    pub value: String,
}

/// Executable configuration and hook inventory for one repository.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RepositoryRisk {
    pub root: String,
    pub git_common_dir: String,
    pub fingerprint: String,
    pub items: Vec<RiskItem>,
}

/// One configured credential helper with the config scope that defined it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CredentialHelperInfo {
    pub origin: String,
    pub helper: String,
}

/// Repository trust state derived from executable configuration and hooks.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GitTrustView {
    /// `trusted`, `approval_required`, `fingerprint_changed` or `ignored`.
    pub state: String,
    pub fingerprint: String,
    pub approved_fingerprint: Option<String>,
    pub ignored: bool,
    pub items: Vec<RiskItem>,
}

/// Server-side git execution diagnostics surfaced in settings.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GitDiagnostics {
    pub program: String,
    pub version: Option<String>,
    pub min_version: String,
    pub meets_minimum: bool,
    pub program_error: Option<String>,
    pub credential_helpers: Vec<CredentialHelperInfo>,
    pub repository: Option<RepositoryRisk>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust: Option<GitTrustView>,
}

/// Result of clearing one host's stored credentials through git helpers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CredentialClearResult {
    pub host: String,
    pub rejected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkErrorKind {
    Auth,
    HostKey,
    Rejected,
    Network,
}

impl NetworkErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::HostKey => "host_key",
            Self::Rejected => "rejected",
            Self::Network => "network",
        }
    }
}

impl std::fmt::Display for NetworkErrorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RegistryEntry {
    pub id: String,
    pub danger: DangerLevel,
    pub params: Vec<String>,
    pub available: bool,
    pub reason: Option<String>,
    /// Whether execution requires a confirm token matching the target.
    /// Mirrors the server-side spec so clients never synthesize the
    /// requirement from the danger level alone.
    pub needs_confirm: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("user git is not enabled; set user_git.enabled=true with repo_root")]
    NotEnabled,
    #[error("user git repository is not initialized: {0}")]
    NotInitialized(String),
    #[error("path escapes the repository: {0}")]
    PathEscape(String),
    #[error("unknown git action: {0}")]
    UnknownAction(String),
    #[error("git action unavailable: {0}")]
    Unavailable(String),
    #[error("repository is not trusted: {0}")]
    Untrusted(String),
    #[error("git precondition failed: {0}")]
    Precondition(String),
    #[error(
        "confirmation required for destructive action '{0}'; pass confirm matching the target"
    )]
    ConfirmRequired(String),
    #[error("git command failed: {0}")]
    Command(String),
    #[error("git network failure [{kind}]: {detail}")]
    Network {
        kind: NetworkErrorKind,
        detail: String,
    },
    #[error("git command timed out after {0}ms")]
    Timeout(u64),
}

pub type GitResult<T> = Result<T, GitError>;

impl From<GitError> for crate::ApiError {
    fn from(err: GitError) -> Self {
        match &err {
            GitError::UnknownAction(_) | GitError::PathEscape(_) | GitError::Precondition(_) => {
                crate::ApiError::Validation(err.to_string())
            }
            GitError::NotInitialized(_) => crate::ApiError::NotFound {
                entity_type: "user-git".to_string(),
                id: err.to_string(),
            },
            GitError::NotEnabled
            | GitError::Unavailable(_)
            | GitError::Untrusted(_)
            | GitError::ConfirmRequired(_) => crate::ApiError::Conflict(err.to_string()),
            GitError::Timeout(_) => crate::ApiError::Timeout(err.to_string()),
            GitError::Network { .. } => crate::ApiError::execution_categorized(
                err.to_string(),
                crate::ApiErrorCategory::ServiceUnavailable,
            ),
            GitError::Command(_) => crate::ApiError::execution(err.to_string()),
        }
    }
}
