//! User repository Git domain: read-only queries over the user-visible
//! repository plus the single converging write entry.
//!
//! The checkpoint bare repository and its object-store helpers are never
//! reused here. Every call shells out to the `git` binary with an argument
//! array and parses only machine-stable formats.

pub mod actions;
mod askpass;
pub mod config;
pub mod diagnostics;
pub mod llm;
pub mod parse;
pub mod queries;
pub mod registry;
mod repo;
pub mod runner;
mod trust;
pub mod types;

pub use actions::{execute_action, ActionRequest};
pub use config::{git_config, repo_root};
pub use diagnostics::{clear_saved_credential, diagnostics};
pub use llm::suggest_commit_message;
pub use parse::{
    parse_branches, parse_diff_unified, parse_log_entries, parse_porcelain_v2_branch_info,
    parse_porcelain_v2_files, parse_stash_list, parse_tags,
};
pub use queries::{
    blame, branches, commit_files, commits, diff_refs, diff_staged, diff_unstaged, discover,
    file_entries, fingerprint, git_file, ignored_paths, line_counts, meta, push_preview, reflog,
    refs_summary, remotes, stash_list, status, submodule_status, tags, worktrees, CommitQuery,
};
pub use registry::{action_registry, registry_snapshot};
pub use types::{
    AuthorEntry, BlameLine, BranchEntry, CommitEntry, CommitFileEntry, CommitRefs,
    CredentialClearResult, CredentialHelperInfo, DangerLevel, DiffFileView, DiffHunk, DiscoverView,
    FileEntry, FileListView, Fingerprint, GitDiagnostics, GitError, GitFileView, GitResult,
    LineCountEntry, NetworkErrorKind, OperationInfo, OperationState, ReflogEntry, RefsSummary,
    RegistryEntry, RemoteEntry, RepoMeta, RepositoryRisk, RiskItem, StashEntry, StatusView,
    SubmoduleEntry, TagEntry, WorktreeEntry,
};
