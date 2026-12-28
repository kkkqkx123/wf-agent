use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use wf_types::config::file_checkpoint::FailureBehavior;
use wf_types::config::CheckpointIgnoreLayer;

use crate::file::util::normalize_posix_separators;
use crate::file::FileState;
use checkpoint_base::error::CheckpointError;

/// Hardcoded ignore names.
/// Any directory (or file) with these names is excluded from scanning at any
/// depth, and restore never deletes them.
/// Ignore stacking order: these repository-local excludes come first, then
/// the workspace's own `.gitignore` files, then custom patterns.
/// `.wf-checkpoint-git` is the independent bare object store: it is never
/// scanned, committed or deleted by restore.
pub const HARDCODED_IGNORE_DIRS: &[&str] =
    &[".git", "node_modules", ".wf-checkpoint-git", ".wf-user"];

/// Volatile subdirectories of the project `.wf` directory: synced project
/// configuration lives directly under `.wf` and stays tracked, while
/// machine-local metadata and spill output live here and must never enter
/// scans, commits or restores.
pub const VOLATILE_WF_SUBDIRS: &[&str] = &["meta", "tmp"];
/// Whether a workspace-relative posix path falls inside a volatile `.wf`
/// subdirectory (the directory itself or anything beneath it). Tracked
/// `.wf` roots such as `.wf/config.toml` are not volatile.
pub fn is_volatile_wf_path(relative_path: &str) -> bool {
    let mut parts = relative_path.split('/');
    match parts.next() {
        Some(".wf") => match parts.next() {
            Some(dir) if VOLATILE_WF_SUBDIRS.contains(&dir) => true,
            // Machine-local state under a persistent directory policy root
            // (for example `.wf/plan/.state/...`) never enters checkpoints.
            Some(_) => parts.next() == Some(".state"),
            None => false,
        },
        // Migrated user-level config lives under `.wf-user/` and must never
        // be captured by checkpoint scans.
        Some(".wf-user") => true,
        _ => false,
    }
}

/// Files larger than this are not read into checkpoint content by default.
/// They stay on disk untouched: never captured, never restored, never
/// deleted. `0` disables the limit.
pub const DEFAULT_MAX_FILE_SIZE: u64 = 10 * 1024 * 1024;

/// Configuration for workspace scanning and content capture.
#[derive(Debug, Clone)]
pub struct ScanConfig {
    /// Additional operator ignore patterns (gitignore syntax, one ordered
    /// layer anchored at the workspace root).
    pub custom_ignore_patterns: Vec<String>,
    /// Structured directory-policy ignore layers: each layer is anchored at
    /// its policy root and evaluated independently, so negation only
    /// reverses earlier patterns of the same layer.
    pub policy_ignore_layers: Vec<CheckpointIgnoreLayer>,
    /// Workspace-relative tracked prefixes that override user-side git
    /// ignores (workspace `.gitignore` and delegated repository excludes).
    /// They never override hardcoded, operator or policy-layer excludes.
    pub force_include_prefixes: Vec<String>,
    /// Per-file error handling: `Error` propagates, `Warn` logs and skips,
    /// `Ignore` skips silently.
    pub failure_behavior: FailureBehavior,
    /// Per-file content cap. Files above it are recorded as opaque
    /// oversized entries so capture never holds their bytes in memory and
    /// restore never touches them. `0` disables the cap.
    pub max_file_size: u64,
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self {
            custom_ignore_patterns: Vec::new(),
            policy_ignore_layers: Vec::new(),
            force_include_prefixes: Vec::new(),
            failure_behavior: FailureBehavior::default(),
            max_file_size: DEFAULT_MAX_FILE_SIZE,
        }
    }
}

/// Result of a full workspace scan.
#[derive(Debug, Clone)]
pub struct WorkspaceScan {
    /// Hashed file states with workspace-relative paths.
    pub files: Vec<FileState>,
    /// All visited directories (relative, posix separators), excluding
    /// ignored ones.
    pub dirs: Vec<String>,
    /// Directories that contain no files (recreated on restore).
    pub empty_dirs: Vec<String>,
    /// Paths that exceeded the content cap during the scan. Their bytes
    /// were never read (`hash` is empty, `oversized` is set on the
    /// matching `FileState`); capture and restore treat them as opaque.
    pub oversized: Vec<String>,
    /// Nested Git boundaries found during the scan (submodule checkouts
    /// and independent embedded repositories), each with its resolved
    /// HEAD pointer. Their contents are opaque to the outer workspace.
    pub nested_repos: Vec<NestedRepoState>,
    /// True when the workspace belongs to a user git repository but the
    /// delegated ignore verdict could not be obtained for the whole scan.
    /// Capture can safely proceed with the static layers; restore-side extra
    /// deletion must not treat unverified worktree files as deletable.
    pub user_git_ignores_unverified: bool,
}

/// One nested Git boundary found inside the workspace: a directory
/// containing `.git` (a submodule checkout or an independent embedded
/// repository). Real Git treats such a directory as opaque to the outer
/// repository — its working files are never tracked, its `.gitignore`
/// files are never read, and only the pointer (HEAD commit) belongs to
/// the outer history. The checkpoint model mirrors that contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NestedRepoState {
    /// Workspace-relative directory that contains `.git`.
    pub path: String,
    /// HEAD commit id when resolvable (loose ref, packed-refs or detached
    /// HEAD); `None` when the nested store cannot be read.
    pub head_commit: Option<String>,
    /// `.git` is a gitfile pointer (submodule / linked worktree) rather
    /// than a repository directory.
    pub is_gitfile: bool,
}

/// Probe one directory for a nested Git boundary and resolve its HEAD.
/// Best effort: any read failure yields `head_commit: None` instead of
/// blocking the scan.
pub(crate) fn probe_nested_repo(root: &Path, dir_relative: &str) -> Option<NestedRepoState> {
    let dir = root.join(dir_relative);
    let git = dir.join(".git");
    let metadata = fs::symlink_metadata(&git).ok()?;
    let is_gitfile = metadata.is_file();
    let git_dir = if metadata.is_dir() {
        git
    } else if is_gitfile {
        let content = fs::read_to_string(&git).ok()?;
        let target = content.strip_prefix("gitdir:")?.trim();
        let target_path = std::path::Path::new(target);
        if target_path.is_absolute() {
            target_path.to_path_buf()
        } else {
            dir.join(target_path)
        }
    } else {
        return None;
    };
    Some(NestedRepoState {
        path: dir_relative.to_string(),
        head_commit: read_nested_head(&git_dir),
        is_gitfile,
    })
}

/// Whether a string is a 40-char hex object id (nested HEAD / ref targets).
fn is_loose_object_id(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Resolve the HEAD commit of a nested repository: detached HEAD is read
/// directly; a symbolic HEAD is resolved through the loose ref file and
/// then `packed-refs`. `None` when nothing resolves.
fn read_nested_head(git_dir: &Path) -> Option<String> {
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    if is_loose_object_id(head) {
        return Some(head.to_string());
    }
    let refname = head.strip_prefix("ref: ")?.trim();
    if let Ok(id) = fs::read_to_string(git_dir.join(refname)) {
        let id = id.trim();
        if is_loose_object_id(id) {
            return Some(id.to_string());
        }
    }
    let packed = fs::read_to_string(git_dir.join("packed-refs")).ok()?;
    for line in packed.lines() {
        if line.starts_with('#') || line.starts_with('^') {
            continue;
        }
        let mut parts = line.splitn(2, ' ');
        let (Some(id), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        if name.trim() == refname && is_loose_object_id(id) {
            return Some(id.to_string());
        }
    }
    None
}

/// Whether a workspace-relative path is protected by the hardcoded ignore
/// rules: any path component equals a hardcoded name, or the path falls
/// inside a volatile `.wf` subdirectory.
pub fn is_hardcoded_ignored(relative_path: &str) -> bool {
    if is_volatile_wf_path(relative_path) {
        return true;
    }
    relative_path
        .split('/')
        .any(|part| HARDCODED_IGNORE_DIRS.contains(&part))
}

/// Ignore patterns excluding a SQLite database file inside the workspace
/// plus its WAL sidecars. Returns empty when the database lives outside
/// the workspace root.
pub fn storage_exclude_patterns(root: &Path, db_path: Option<&Path>) -> Vec<String> {
    let Some(db) = db_path else {
        return Vec::new();
    };
    let Ok(relative) = db.strip_prefix(root) else {
        return Vec::new();
    };
    let posix = crate::file::util::normalize_posix_separators(&relative.to_string_lossy());
    if posix.is_empty() {
        return Vec::new();
    }
    vec![
        format!("/{posix}"),
        format!("/{posix}-wal"),
        format!("/{posix}-shm"),
        format!("/{posix}-journal"),
    ]
}

fn custom_search(custom: &[String]) -> gix_ignore::Search {
    gix_ignore::Search::from_overrides(custom.iter().cloned(), Default::default())
}

fn search_is_ignored(
    search: &gix_ignore::Search,
    relative_path: &str,
    is_dir: Option<bool>,
) -> bool {
    let path = gix_object::bstr::BStr::new(relative_path.as_bytes());
    match search.pattern_matching_relative_path(
        path,
        is_dir,
        gix_ignore::glob::pattern::Case::Sensitive,
    ) {
        Some(m) => !m.pattern.is_negative(),
        None => false,
    }
}

/// True when a workspace-relative path is inside a forced-include prefix or
/// is an ancestor directory of one (ancestors must be traversed so the
/// tracked region is reachable even when a parent directory is ignored).
fn path_force_included(relative_path: &str, prefixes: &[String]) -> bool {
    let candidate = relative_path.trim_matches('/');
    prefixes.iter().any(|prefix| {
        let prefix = prefix.trim_matches('/');
        if prefix.is_empty() {
            return false;
        }
        candidate == prefix
            || candidate.starts_with(&format!("{prefix}/"))
            || prefix.starts_with(&format!("{candidate}/"))
    })
}

/// Single ignore predicate shared by full scans and one-off path checks:
/// hardcoded excludes first, then every ancestor directory (so a bare
/// directory name matches at any depth), then the path itself as a
/// directory and as a file.
fn path_is_ignored(search: &gix_ignore::Search, relative_path: &str) -> bool {
    if is_hardcoded_ignored(relative_path) {
        return true;
    }
    for ancestor in ancestors(relative_path) {
        if search_is_ignored(search, &ancestor, Some(true)) {
            return true;
        }
    }
    if search_is_ignored(search, relative_path, Some(true)) {
        return true;
    }
    search_is_ignored(search, relative_path, Some(false))
}

/// Standalone gitignore verdict for an anchor-relative posix path, without
/// the hardcoded excludes. Shares the ancestor walk with full scans so tool
/// discovery and checkpoint capture read the same workspace ignore files.
pub fn gitignore_ignored(search: &gix_ignore::Search, anchor_relative_path: &str) -> bool {
    for ancestor in ancestors(anchor_relative_path) {
        if search_is_ignored(search, &ancestor, Some(true)) {
            return true;
        }
    }
    if search_is_ignored(search, anchor_relative_path, Some(true)) {
        return true;
    }
    search_is_ignored(search, anchor_relative_path, Some(false))
}

/// Collect every `.gitignore` under an anchor directory into one search,
/// each file anchored at its own directory. Hardcoded directories are not
/// traversed. Unreadable branches are skipped best effort: a missing ignore
/// file must not fail the caller, it only narrows what is hidden.
pub fn collect_gitignore_search(anchor: &Path) -> gix_ignore::Search {
    let mut search = custom_search(&[]);
    collect_gitignore_files(anchor, anchor, &mut search);
    search
}

fn collect_gitignore_files(root: &Path, current: &Path, search: &mut gix_ignore::Search) {
    let gitignore_path = current.join(".gitignore");
    if let Ok(bytes) = std::fs::read(&gitignore_path) {
        search.add_patterns_buffer(
            &bytes,
            gitignore_path.clone(),
            Some(root),
            Default::default(),
        );
    }
    let Ok(entries) = fs::read_dir(current) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false) {
            continue;
        }
        let name = entry.file_name();
        if HARDCODED_IGNORE_DIRS.contains(&name.to_string_lossy().as_ref()) {
            continue;
        }
        // Nested repositories are opaque: their `.gitignore` files are
        // never folded into the outer workspace's ignore stack.
        let relative = path_to_relative(root, &entry.path());
        if relative
            .as_deref()
            .is_some_and(|rel| probe_nested_repo(root, rel).is_some())
        {
            continue;
        }
        if relative.as_deref().is_some_and(is_volatile_wf_path) {
            continue;
        }
        collect_gitignore_files(root, &entry.path(), search);
    }
}

fn ancestors(relative_path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = PathBuf::from(relative_path);
    while let Some(parent) = current.parent() {
        let s = normalize_posix_separators(&parent.to_string_lossy());
        if s.is_empty() || s == "." {
            break;
        }
        out.push(s.clone());
        current = parent.to_path_buf();
    }
    out
}

/// Mutable outputs threaded through the recursive directory scan: hashed
/// files, visited directories and the nested Git boundaries found.
struct ScanOutputs {
    files: Vec<FileState>,
    dirs: Vec<String>,
    oversized: Vec<String>,
    nested_repos: Vec<NestedRepoState>,
}

impl ScanOutputs {
    fn new() -> Self {
        Self {
            files: Vec::new(),
            dirs: Vec::new(),
            oversized: Vec::new(),
            nested_repos: Vec::new(),
        }
    }
}

/// A directory-policy ignore layer compiled into its own ordered search.
/// Matching runs against the path relative to the policy root, so patterns
/// keep native gitignore semantics (no-slash patterns match any depth,
/// leading `/` anchors at the root, `!` reverses earlier patterns of this
/// same layer only).
struct CompiledIgnoreLayer {
    root: String,
    matcher: gix_ignore::Search,
}

impl CompiledIgnoreLayer {
    fn compile(layer: &CheckpointIgnoreLayer) -> Option<Self> {
        let root = wf_types::config::file_scope::normalize_scope_path(&layer.root);
        if root.is_empty() || root == "." || layer.patterns.is_empty() {
            return None;
        }
        Some(Self {
            root,
            matcher: custom_search(&layer.patterns),
        })
    }

    fn ignored(&self, relative_path: &str) -> bool {
        let Some(subpath) = path_under_root(relative_path, &self.root) else {
            return false;
        };
        for ancestor in ancestors(subpath) {
            if search_is_ignored(&self.matcher, &ancestor, Some(true)) {
                return true;
            }
        }
        if search_is_ignored(&self.matcher, subpath, Some(true)) {
            return true;
        }
        search_is_ignored(&self.matcher, subpath, Some(false))
    }
}

fn looks_like_git_repo(repo_root: &Path) -> bool {
    let dotgit = repo_root.join(".git");
    dotgit.is_file() || dotgit.join("HEAD").is_file() || dotgit.join("commondir").is_file()
}

fn path_under_root<'a>(relative_path: &'a str, root: &str) -> Option<&'a str> {
    if relative_path == root {
        return None;
    }
    relative_path
        .strip_prefix(root)
        .and_then(|rest| rest.strip_prefix('/'))
}

/// State of the user-git ignore delegation for one scan.
enum DelegationState {
    /// No repository root was configured for this scanner.
    Disabled,
    /// Delegation queries are working; workspace-relative paths are mapped
    /// through the repository-relative workspace prefix.
    Ready {
        repo_root: PathBuf,
        workspace_prefix: String,
    },
    /// A repository root was configured but discovery or a query failed.
    Unavailable,
}

struct DelegationRunner {
    state: DelegationState,
}

impl DelegationRunner {
    fn new(user_repo_root: Option<&Path>, scan_root: &Path) -> Self {
        let Some(repo_root) = user_repo_root else {
            return Self {
                state: DelegationState::Disabled,
            };
        };
        let canonical_base =
            fs::canonicalize(scan_root).unwrap_or_else(|_| scan_root.to_path_buf());
        let canonical_repo =
            fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
        if !looks_like_git_repo(&canonical_repo) {
            // Structural `.git` placeholders (for example a bare directory
            // with no HEAD) are not a usable repository oracle; treat them
            // as "no repo configured" rather than a failed delegation.
            return Self {
                state: DelegationState::Disabled,
            };
        }
        match canonical_base.strip_prefix(&canonical_repo) {
            Ok(prefix) => Self {
                state: DelegationState::Ready {
                    repo_root: canonical_repo,
                    workspace_prefix: normalize_posix_separators(&prefix.to_string_lossy()),
                },
            },
            Err(_) => {
                tracing::warn!(
                    repo_root = %canonical_repo.display(),
                    workspace = %canonical_base.display(),
                    "user git ignore delegation is unavailable: workspace is outside the repository root"
                );
                Self {
                    state: DelegationState::Unavailable,
                }
            }
        }
    }

    fn unverified(&self) -> bool {
        matches!(self.state, DelegationState::Unavailable)
    }

    /// Query the user's git for workspace-relative candidate paths. Returns
    /// `None` when delegation is inactive or failed; a failure transitions
    /// the runner to `Unavailable` so later levels do not repeat the broken
    /// process and restore can detect the unverified state.
    fn query(&mut self, workspace_paths: &[String]) -> Option<HashSet<String>> {
        let (repo_root, workspace_prefix) = match &self.state {
            DelegationState::Ready {
                repo_root,
                workspace_prefix,
            } => (repo_root.clone(), workspace_prefix.clone()),
            DelegationState::Disabled | DelegationState::Unavailable => return None,
        };
        if workspace_paths.is_empty() {
            return Some(HashSet::new());
        }
        let repo_paths: Vec<String> = workspace_paths
            .iter()
            .map(|path| {
                if workspace_prefix.is_empty() {
                    path.clone()
                } else {
                    format!("{workspace_prefix}/{path}")
                }
            })
            .collect();
        let Some(ignored) = crate::git_store::external::user_ignored_paths(&repo_root, &repo_paths)
        else {
            tracing::warn!(
                repo_root = %repo_root.display(),
                "user git ignore delegation failed; falling back to static ignore layers"
            );
            self.state = DelegationState::Unavailable;
            return None;
        };
        let matched: HashSet<String> = ignored
            .into_iter()
            .filter_map(|repo_path| {
                let normalized = normalize_posix_separators(&repo_path);
                if workspace_prefix.is_empty() {
                    Some(normalized)
                } else {
                    normalized
                        .strip_prefix(&format!("{workspace_prefix}/"))
                        .map(str::to_string)
                }
            })
            .collect();
        Some(matched)
    }
}

/// Recursive workspace scanner: enumerates files, applies ignore rules
/// (hardcoded + per-directory `.gitignore` + custom patterns + policy layers
/// + delegated user-git ignores) and computes content hashes.
pub struct WorkspaceScanner {
    config: ScanConfig,
    matcher: gix_ignore::Search,
    policy_layers: Vec<CompiledIgnoreLayer>,
    /// User repository root for ignore delegation. When set, paths the
    /// user's own git reports as ignored are removed before traversal and
    /// hashing, keeping checkpoint ignore verdicts consistent with the
    /// user's git view. Capture-side scans enable this; restore-side scans
    /// also enable it to keep the same ignore universe, while refusing
    /// unverified deletions when delegation fails.
    user_repo_root: Option<std::path::PathBuf>,
}

impl WorkspaceScanner {
    pub fn new(config: ScanConfig) -> Self {
        let matcher = custom_search(&config.custom_ignore_patterns);
        let policy_layers = config
            .policy_ignore_layers
            .iter()
            .filter_map(CompiledIgnoreLayer::compile)
            .collect();
        Self {
            config,
            matcher,
            policy_layers,
            user_repo_root: None,
        }
    }

    /// Delegate the final ignore verdict to the user's own repository.
    /// Best-effort: when the root is absent, not a repository, or git is
    /// unavailable, scans behave as if no delegation was configured.
    pub fn with_user_repo_root(mut self, root: Option<std::path::PathBuf>) -> Self {
        self.user_repo_root = root;
        self
    }

    pub fn config(&self) -> &ScanConfig {
        &self.config
    }

    /// Query delegated user-git ignores for a batch of workspace-relative
    /// paths. Used by incremental collectors/watchers that do not run a
    /// full scan. Returns `None` when delegation is inactive or failed.
    pub(crate) fn delegated_ignored_batch(
        &self,
        scan_root: &Path,
        workspace_paths: &[String],
    ) -> Option<HashSet<String>> {
        DelegationRunner::new(self.user_repo_root.as_deref(), scan_root).query(workspace_paths)
    }

    /// Whether a workspace-relative path matches the hardcoded, operator or
    /// policy-layer ignore rules. Paths covered only by workspace
    /// `.gitignore` or user-git delegation additionally require a scan-built
    /// retrieval; use `scan` for those.
    pub fn is_ignored(&self, relative_path: &str) -> bool {
        if is_hardcoded_ignored(relative_path) {
            return true;
        }
        if path_is_ignored(&self.matcher, relative_path) {
            return true;
        }
        self.policy_layers
            .iter()
            .any(|layer| layer.ignored(relative_path))
    }

    /// Scan the workspace root recursively and return hashed file states,
    /// visited directories and empty directories. Per-directory `.gitignore`
    /// files are collected upfront and evaluated as their own layer; operator
    /// patterns, policy layers and delegated user-git ignores stay separate
    /// layers evaluated before descending into a directory.
    pub fn scan(&self, root: &Path) -> Result<WorkspaceScan, CheckpointError> {
        self.scan_with_baseline(root, &HashMap::new())
    }

    /// Incremental scan: entries whose size and modification time match the
    /// baseline reuse the baseline hash without reading bytes. Clock skew or
    /// coarse timestamps fall back to hashing on any mismatch, so the hash
    /// stays authoritative.
    pub fn scan_with_baseline(
        &self,
        root: &Path,
        baseline: &HashMap<String, FileState>,
    ) -> Result<WorkspaceScan, CheckpointError> {
        let mut git_search = custom_search(&[]);
        self.collect_gitignore(root, root, &mut git_search)?;
        let mut delegation = DelegationRunner::new(self.user_repo_root.as_deref(), root);

        struct PendingEntry {
            absolute: PathBuf,
            relative: String,
            is_dir: bool,
            force_included: bool,
        }

        let mut out = ScanOutputs::new();
        let mut level: Vec<(PathBuf, String)> = vec![(root.to_path_buf(), String::new())];
        while !level.is_empty() {
            let mut pending: Vec<PendingEntry> = Vec::new();
            for (current, _current_relative) in level {
                let entries = match fs::read_dir(&current) {
                    Ok(entries) => entries,
                    Err(err) => {
                        self.handle_failure(
                            &format!("failed to read directory '{}'", current.display()),
                            &err,
                        )?;
                        continue;
                    }
                };
                let mut entries: Vec<_> = match entries.collect::<Result<Vec<_>, _>>() {
                    Ok(entries) => entries,
                    Err(err) => {
                        self.handle_failure(
                            &format!("failed to read directory '{}'", current.display()),
                            &err,
                        )?;
                        continue;
                    }
                };
                entries.sort_by_key(|entry| entry.file_name());
                for entry in entries {
                    let file_type = match entry.file_type() {
                        Ok(file_type) => file_type,
                        Err(err) => {
                            self.handle_failure(
                                &format!("failed to stat '{}'", entry.path().display()),
                                &err,
                            )?;
                            continue;
                        }
                    };
                    let Some(relative) = path_to_relative(root, &entry.path()) else {
                        continue;
                    };
                    if is_hardcoded_ignored(&relative) {
                        continue;
                    }
                    // Operator and policy layers are monotone denials: their
                    // own negations resolve inside the layer, but a negative
                    // verdict never overrides another layer's exclusion.
                    if path_is_ignored(&self.matcher, &relative) {
                        continue;
                    }
                    if self
                        .policy_layers
                        .iter()
                        .any(|layer| layer.ignored(&relative))
                    {
                        continue;
                    }
                    let force_included =
                        path_force_included(&relative, &self.config.force_include_prefixes);
                    if !force_included && path_is_ignored(&git_search, &relative) {
                        continue;
                    }
                    let is_dir = file_type.is_dir();
                    let is_file = file_type.is_file();
                    if !is_dir && !is_file {
                        continue;
                    }
                    pending.push(PendingEntry {
                        absolute: entry.path(),
                        relative,
                        is_dir,
                        force_included,
                    });
                }
            }

            let delegation_paths: Vec<String> = pending
                .iter()
                .filter(|entry| !entry.force_included)
                .map(|entry| entry.relative.clone())
                .collect();
            let delegated_ignored = delegation.query(&delegation_paths);
            let mut next_level: Vec<(PathBuf, String)> = Vec::new();
            for entry in pending {
                if delegated_ignored
                    .as_ref()
                    .is_some_and(|ignored| ignored.contains(&entry.relative))
                {
                    continue;
                }
                if entry.is_dir {
                    // A directory with its own `.git` (dir or gitfile) is a
                    // nested repository: opaque to the outer workspace. Record
                    // the pointer and do not traverse its contents.
                    if let Some(nested) = probe_nested_repo(root, &entry.relative) {
                        out.nested_repos.push(nested);
                        continue;
                    }
                    out.dirs.push(entry.relative.clone());
                    next_level.push((entry.absolute, entry.relative));
                } else {
                    match self.hash_file_with_baseline(
                        &entry.relative,
                        &entry.absolute,
                        baseline,
                        &mut out,
                    ) {
                        Ok(state) => out.files.push(state),
                        Err(CheckpointError::Io(err)) => {
                            self.handle_failure(
                                &format!("failed to hash '{}'", entry.relative),
                                &err,
                            )?;
                        }
                        Err(err) => return Err(err),
                    }
                }
            }
            level = next_level;
        }
        let mut scan = WorkspaceScan {
            files: out.files,
            dirs: out.dirs,
            empty_dirs: Vec::new(),
            oversized: out.oversized,
            nested_repos: out.nested_repos,
            user_git_ignores_unverified: delegation.unverified(),
        };
        scan.empty_dirs = find_empty_dirs(&scan.dirs, &scan.files);
        Ok(scan)
    }

    /// Read every `.gitignore` under the workspace into the shared search,
    /// with each file anchored at its own directory.
    /// `.git`/`node_modules` directories are not traversed.
    fn collect_gitignore(
        &self,
        root: &Path,
        current: &Path,
        search: &mut gix_ignore::Search,
    ) -> Result<(), CheckpointError> {
        let gitignore_path = current.join(".gitignore");
        if let Ok(bytes) = std::fs::read(&gitignore_path) {
            search.add_patterns_buffer(
                &bytes,
                gitignore_path.clone(),
                Some(root),
                Default::default(),
            );
        }

        let entries = match fs::read_dir(current) {
            Ok(entries) => entries,
            Err(err) => {
                return self.handle_failure(
                    &format!("failed to read directory '{}'", current.display()),
                    &err,
                );
            }
        };
        let mut entries: Vec<_> = match entries.collect::<Result<Vec<_>, _>>() {
            Ok(entries) => entries,
            Err(err) => {
                return self.handle_failure(
                    &format!("failed to read directory '{}'", current.display()),
                    &err,
                );
            }
        };
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let is_dir = entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
            if !is_dir {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if HARDCODED_IGNORE_DIRS.contains(&name.as_ref()) {
                continue;
            }
            // Nested repositories are opaque: their `.gitignore` files are
            // never folded into the outer workspace's ignore stack.
            let relative = path_to_relative(root, &entry.path());
            if relative
                .as_deref()
                .is_some_and(|rel| probe_nested_repo(root, rel).is_some())
            {
                continue;
            }
            if relative.as_deref().is_some_and(is_volatile_wf_path) {
                continue;
            }
            self.collect_gitignore(root, &entry.path(), search)?;
        }
        Ok(())
    }

    fn hash_file_with_baseline(
        &self,
        relative: &str,
        absolute: &Path,
        baseline: &HashMap<String, FileState>,
        out: &mut ScanOutputs,
    ) -> Result<FileState, CheckpointError> {
        use std::io::Read;
        let metadata = fs::metadata(absolute)?;
        let size = metadata.len();
        let last_modified = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        // Oversized files are recorded without reading their bytes: the
        // content cap makes them opaque to capture and restore, and
        // hashing them would page gigabytes through memory for nothing.
        if self.config.max_file_size > 0 && size > self.config.max_file_size {
            out.oversized.push(relative.to_string());
            return Ok(FileState {
                path: relative.to_string(),
                hash: String::new(),
                size,
                last_modified,
                deleted: false,
                oversized: true,
            });
        }
        if let Some(previous) = baseline.get(relative) {
            if previous.size == size
                && previous.last_modified == last_modified
                && !previous.hash.is_empty()
            {
                return Ok(FileState {
                    path: relative.to_string(),
                    hash: previous.hash.clone(),
                    size,
                    last_modified,
                    deleted: false,
                    oversized: previous.oversized,
                });
            }
        }
        let file = std::fs::File::open(absolute)?;
        let mut reader = std::io::BufReader::with_capacity(65536, file);
        let mut hasher = sha2::Sha256::new();
        use sha2::Digest;
        let mut buf = [0u8; 65536];
        loop {
            let read = reader.read(&mut buf)?;
            if read == 0 {
                break;
            }
            hasher.update(&buf[..read]);
        }
        let hash = hasher
            .finalize()
            .iter()
            .map(|b| format!("{:02x}", b))
            .collect();
        Ok(FileState {
            path: relative.to_string(),
            hash,
            size,
            last_modified,
            deleted: false,
            oversized: false,
        })
    }

    fn handle_failure(&self, ctx: &str, err: &std::io::Error) -> Result<(), CheckpointError> {
        match self.config.failure_behavior {
            FailureBehavior::Error => Err(CheckpointError::Io(std::io::Error::other(format!(
                "{ctx}: {err}"
            )))),
            FailureBehavior::Warn => {
                tracing::warn!("{ctx}: {err}");
                Ok(())
            }
            FailureBehavior::Ignore => Ok(()),
        }
    }
}

/// Compute the workspace-relative posix path of an entry.
fn path_to_relative(root: &Path, path: &Path) -> Option<String> {
    path.strip_prefix(root)
        .ok()
        .map(|p| normalize_posix_separators(&p.to_string_lossy()))
}

/// Directories without any file underneath: collect every ancestor directory
/// of a file, then keep the visited directories that are not among them.
fn find_empty_dirs(dirs: &[String], files: &[FileState]) -> Vec<String> {
    let mut non_empty: HashSet<String> = HashSet::new();
    for file in files {
        let mut dir = PathBuf::from(&file.path);
        while let Some(parent) = dir.parent() {
            let s = normalize_posix_separators(&parent.to_string_lossy());
            if s.is_empty() || s == "." {
                break;
            }
            non_empty.insert(s);
            dir = parent.to_path_buf();
        }
    }
    dirs.iter()
        .filter(|dir| !non_empty.contains(*dir))
        .cloned()
        .collect()
}

#[cfg(test)]
#[path = "scan/tests.rs"]
mod tests;
