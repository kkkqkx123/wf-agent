use base64::Engine as _;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::config::{
    command_timeout_ms, find_repo_root, is_repo_dir, normalize_join, repo_root_for,
    validate_branch_ref, validate_pathspec, validate_remote_name, validate_repo_path,
    validate_revision_token, validated_request_dir,
};
use super::parse::{
    compute_display_parents, escape_ere_literal, log_format_args, merge_commit_files,
    parse_branches, parse_diff_unified, parse_log_entries, parse_name_status_z, parse_numstat_z,
    parse_porcelain_v2_branch_info, parse_porcelain_v2_files, parse_recent_branch_checkouts,
    parse_stash_list, parse_tags, short_commit,
};
use super::runner::{run_git, run_git_bytes, run_git_with_input};
use super::types::{
    AuthorEntry, BlameLine, BranchEntry, CommitEntry, CommitFileEntry, DiffFileView, DiffHunk,
    DiscoverView, FileEntry, FileListView, Fingerprint, GitError, GitFileView, GitResult,
    LineCountEntry, OperationInfo, OperationState, ReflogEntry, RefsSummary, RemoteEntry, RepoMeta,
    StashEntry, StatusView, SubmoduleEntry, TagEntry, WorktreeEntry,
};
use crate::infra::context::ApiContext;

fn hash_hex(input: &str) -> String {
    let mut hasher = DefaultHasher::new();
    input.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn status_output(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
    ignore_submodules_dirty: bool,
) -> GitResult<(std::path::PathBuf, String)> {
    let root = repo_root_for(ctx, dir)?;
    let timeout = command_timeout_ms(ctx, false);
    let mut args: Vec<&str> = vec![
        "status",
        "--porcelain=v2",
        "--branch",
        "-z",
        "--untracked-files=all",
    ];
    if ignore_submodules_dirty {
        args.push("--ignore-submodules=dirty");
    }
    let out = run_git(ctx, &root, &args, timeout)?;
    Ok((root, out.stdout))
}

fn head_commit(ctx: &ApiContext, root: &std::path::Path, timeout: u64) -> String {
    run_git(ctx, root, &["rev-parse", "HEAD"], timeout)
        .map(|o| o.stdout.trim().to_string())
        .unwrap_or_default()
}

fn branch_summary(ctx: &ApiContext, root: &std::path::Path, timeout: u64) -> String {
    run_git(ctx,
        root,
        &[
            "for-each-ref",
            "--format=%(refname:short)%00%(upstream:short)%00%(ahead)%00%(behind)%00%(objectname:short)%00%(subject)",
            "refs/heads",
        ],
        timeout,
    )
    .map(|o| o.stdout.trim().to_string())
    .unwrap_or_default()
}

fn count_step_lines(path: &Path) -> u32 {
    match std::fs::read_to_string(path) {
        Ok(text) => text
            .lines()
            .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
            .count() as u32,
        Err(_) => 0,
    }
}

fn read_capped_text(path: &Path, cap_bytes: usize) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    let _ = file.by_ref().take(cap_bytes as u64).read_to_end(&mut buf);
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn read_u32_file(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path)
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()
}

/// In-progress operation derived from git-directory marker files, with
/// rebase progress and the merge message draft when available.
fn operation_info(ctx: &ApiContext, root: &Path, timeout: u64) -> OperationInfo {
    let git_dir = run_git(ctx, root, &["rev-parse", "--absolute-git-dir"], timeout)
        .map(|o| o.stdout.trim().to_string())
        .unwrap_or_default();
    if git_dir.is_empty() {
        return OperationInfo::none();
    }
    let gd = Path::new(&git_dir);
    let rebase_merge = gd.join("rebase-merge");
    if rebase_merge.is_dir() {
        let done = count_step_lines(&rebase_merge.join("done"));
        let remaining = count_step_lines(&rebase_merge.join("git-rebase-todo"));
        let total = done + remaining;
        return OperationInfo {
            state: OperationState::Rebase,
            rebase_current: Some(done.max(1)),
            rebase_total: if total > 0 { Some(total) } else { None },
            message_draft: None,
        };
    }
    let rebase_apply = gd.join("rebase-apply");
    if rebase_apply.is_dir() {
        return OperationInfo {
            state: OperationState::Rebase,
            rebase_current: read_u32_file(&rebase_apply.join("next")),
            rebase_total: read_u32_file(&rebase_apply.join("last")),
            message_draft: None,
        };
    }
    if gd.join("MERGE_HEAD").exists() {
        let draft = read_capped_text(&gd.join("MERGE_MSG"), 8192).and_then(|text| {
            let cleaned: Vec<&str> = text.lines().filter(|line| !line.starts_with('#')).collect();
            let joined = cleaned.join("\n").trim().to_string();
            if joined.is_empty() {
                None
            } else {
                Some(joined.chars().take(4096).collect())
            }
        });
        return OperationInfo {
            state: OperationState::Merge,
            rebase_current: None,
            rebase_total: None,
            message_draft: draft,
        };
    }
    if gd.join("CHERRY_PICK_HEAD").exists() {
        return OperationInfo {
            state: OperationState::CherryPick,
            rebase_current: None,
            rebase_total: None,
            message_draft: None,
        };
    }
    if gd.join("REVERT_HEAD").exists() {
        return OperationInfo {
            state: OperationState::Revert,
            rebase_current: None,
            rebase_total: None,
            message_draft: None,
        };
    }
    OperationInfo::none()
}

/// Configured author email, falling back to the identity git would use
/// for a new commit when `user.email` is unset.
fn user_email(ctx: &ApiContext, root: &Path, timeout: u64) -> Option<String> {
    if let Ok(out) = run_git(ctx, root, &["config", "--get", "user.email"], timeout) {
        let value = out.stdout.trim().to_string();
        if !value.is_empty() {
            return Some(value);
        }
    }
    let ident = run_git(ctx, root, &["var", "GIT_AUTHOR_IDENT"], timeout).ok()?;
    let start = ident.stdout.find('<')?;
    let end = ident.stdout[start..].find('>')? + start;
    let email = ident.stdout[start + 1..end].trim().to_string();
    if email.is_empty() {
        None
    } else {
        Some(email)
    }
}

pub fn fingerprint(ctx: &ApiContext, dir: Option<&std::path::Path>) -> GitResult<Fingerprint> {
    let (root, status) = status_output(ctx, dir, false)?;
    let timeout = command_timeout_ms(ctx, false);
    let head = head_commit(ctx, &root, timeout);
    let summary = branch_summary(ctx, &root, timeout);
    Ok(Fingerprint {
        status_hash: hash_hex(&status),
        head,
        branch_summary: hash_hex(&summary),
    })
}

pub fn meta(ctx: &ApiContext, dir: Option<&std::path::Path>) -> GitResult<RepoMeta> {
    let (root, status) = status_output(ctx, dir, false)?;
    let timeout = command_timeout_ms(ctx, false);
    let (branch, upstream, ahead, behind) = parse_porcelain_v2_branch_info(&status);
    let head = head_commit(ctx, &root, timeout);
    let name = root
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "repository".to_string());
    let bare = run_git(ctx, &root, &["rev-parse", "--is-bare-repository"], timeout)
        .map(|o| o.stdout.trim() == "true")
        .unwrap_or(false);
    let branch = if branch.is_empty() {
        run_git(ctx, &root, &["branch", "--show-current"], timeout)
            .map(|o| o.stdout.trim().to_string())
            .unwrap_or_default()
    } else {
        branch
    };
    let git_common_dir = run_git(ctx, &root, &["rev-parse", "--git-common-dir"], timeout)
        .map(|o| {
            let raw = o.stdout.trim();
            let path = Path::new(raw);
            if raw.is_empty() {
                root.join(".git")
            } else if path.is_absolute() {
                path.to_path_buf()
            } else {
                normalize_join(&root, &root.join(path))
            }
        })
        .unwrap_or_else(|_| root.join(".git"))
        .to_string_lossy()
        .to_string();
    let trust = super::trust::status(ctx, &root, timeout);
    let upstream_rewritten = upstream_rewritten(ctx, &root, timeout, upstream.as_deref());
    Ok(RepoMeta {
        name,
        root: root.to_string_lossy().to_string(),
        git_common_dir,
        branch,
        upstream,
        ahead,
        behind,
        head,
        bare,
        operation: operation_info(ctx, &root, timeout),
        user_email: user_email(ctx, &root, timeout),
        upstream_rewritten,
        trust,
    })
}

fn upstream_rewritten(
    ctx: &ApiContext,
    root: &std::path::Path,
    timeout: u64,
    upstream: Option<&str>,
) -> bool {
    if upstream.is_none() {
        return false;
    }
    let full = match run_git(
        ctx,
        root,
        &["rev-parse", "--symbolic-full-name", "@{upstream}"],
        timeout,
    ) {
        Ok(out) => out.stdout.trim().to_string(),
        Err(_) => return false,
    };
    if full.is_empty() {
        return false;
    }
    let log = match run_git(
        ctx,
        root,
        &["reflog", "show", "--format=%H", "-n", "2", &full],
        timeout,
    ) {
        Ok(out) => out.stdout,
        Err(_) => return false,
    };
    let lines: Vec<&str> = log
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() < 2 || lines[0] == lines[1] {
        return false;
    }
    run_git(
        ctx,
        root,
        &["merge-base", "--is-ancestor", lines[1], lines[0]],
        timeout,
    )
    .is_err()
}

fn is_conflicted_entry(entry: &FileEntry) -> bool {
    entry.staged == "U"
        || entry.unstaged == "U"
        || (entry.staged == "A" && entry.unstaged == "A")
        || (entry.staged == "D" && entry.unstaged == "D")
}

const CONFLICT_SCAN_MAX_BYTES: u64 = 1024 * 1024;

fn has_conflict_markers(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim_end();
        line.starts_with("<<<<<<<")
            || line.starts_with(">>>>>>>")
            || line.starts_with("|||||||")
            || line == "======="
    })
}

fn scan_conflict_markers(root: &Path, files: &[FileEntry]) -> (Vec<String>, Vec<String>) {
    let mut unresolved = Vec::new();
    let mut skipped = Vec::new();
    for entry in files.iter().filter(|e| is_conflicted_entry(e)) {
        let path = root.join(&entry.path);
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => {
                skipped.push(entry.path.clone());
                continue;
            }
        };
        if metadata.len() > CONFLICT_SCAN_MAX_BYTES {
            skipped.push(entry.path.clone());
            continue;
        }
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(_) => {
                skipped.push(entry.path.clone());
                continue;
            }
        };
        let probe_end = bytes.len().min(8192);
        if crate::fs::is_binary_bytes(&bytes[..probe_end]) {
            skipped.push(entry.path.clone());
            continue;
        }
        if has_conflict_markers(&String::from_utf8_lossy(&bytes)) {
            unresolved.push(entry.path.clone());
        }
    }
    (unresolved, skipped)
}

pub fn status(ctx: &ApiContext, dir: Option<&std::path::Path>) -> GitResult<StatusView> {
    let (root, output) = status_output(ctx, dir, false)?;
    let timeout = command_timeout_ms(ctx, false);
    let (branch, upstream, ahead, behind) = parse_porcelain_v2_branch_info(&output);
    let files = parse_porcelain_v2_files(&output);
    let mut staged = 0usize;
    let mut unstaged = 0usize;
    let mut untracked = 0usize;
    let mut conflicted = 0usize;
    for f in &files {
        if f.staged == "?" && f.unstaged == "?" {
            untracked += 1;
        } else if is_conflicted_entry(f) {
            conflicted += 1;
        } else {
            if f.staged != "." {
                staged += 1;
            }
            if f.unstaged != "." {
                unstaged += 1;
            }
        }
    }
    let (unresolved_conflicts, conflict_scan_skipped) = scan_conflict_markers(&root, &files);
    Ok(StatusView {
        branch,
        upstream,
        ahead,
        behind,
        staged,
        unstaged,
        untracked,
        conflicted,
        operation: operation_info(ctx, &root, timeout),
        unresolved_conflicts,
        conflict_scan_skipped,
    })
}

/// Repository roots nested below `root`, derived from untracked
/// entries: git already collapses a nested repository into one entry,
/// so detection only walks the entry's ancestor directories.
pub(crate) fn nested_repo_roots(root: &Path, entries: &[FileEntry]) -> Vec<String> {
    let mut checked: HashMap<PathBuf, bool> = HashMap::new();
    let mut roots: BTreeSet<String> = BTreeSet::new();
    for entry in entries.iter().filter(|e| e.staged == "?") {
        let collapsed_dir = entry.path.ends_with('/');
        let rel = entry.path.trim_end_matches('/');
        let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
        if parts.is_empty() {
            continue;
        }
        let depth = if collapsed_dir {
            parts.len()
        } else {
            parts.len().saturating_sub(1)
        };
        for len in 1..=depth.min(parts.len()) {
            let prefix = parts[..len].join("/");
            let is_repo = *checked
                .entry(root.join(&prefix))
                .or_insert_with(|| is_repo_dir(&root.join(&prefix)));
            if is_repo {
                roots.insert(prefix);
                break;
            }
        }
    }
    roots.into_iter().collect()
}

pub fn file_entries(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
    ignore_submodules_dirty: bool,
) -> GitResult<FileListView> {
    let (root, output) = status_output(ctx, dir, ignore_submodules_dirty)?;
    let entries = parse_porcelain_v2_files(&output);
    let nested_roots = nested_repo_roots(&root, &entries);
    let files = entries
        .into_iter()
        .filter(|entry| {
            !nested_roots.iter().any(|nested| {
                entry.path == *nested || entry.path.starts_with(&format!("{nested}/"))
            })
        })
        .collect();
    Ok(FileListView {
        files,
        nested_roots,
    })
}

/// Ignored paths at directory granularity: `matching` mode reports
/// each ignored entry once (an ignored directory as the directory
/// itself) instead of expanding every ignored file inside it.
pub fn ignored_paths(ctx: &ApiContext, dir: Option<&std::path::Path>) -> GitResult<Vec<String>> {
    let root = repo_root_for(ctx, dir)?;
    let timeout = command_timeout_ms(ctx, false);
    let out = run_git(
        ctx,
        &root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored=matching",
            "--untracked-files=all",
        ],
        timeout,
    )?;
    let mut paths = Vec::new();
    for record in out.stdout.split('\0') {
        if let Some(path) = record.strip_prefix("! ") {
            paths.push(path.to_string());
            if paths.len() >= 1000 {
                break;
            }
        }
    }
    Ok(paths)
}

const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

struct UntrackedCountEntry {
    mtime_secs: u64,
    mtime_nanos: u64,
    size: u64,
    lines: i64,
    binary: bool,
}

fn untracked_count_cache() -> &'static Mutex<HashMap<PathBuf, UntrackedCountEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, UntrackedCountEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn count_untracked_lines(path: &Path) -> (Option<u64>, bool) {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(_) => return (None, false),
    };
    let (mtime_secs, mtime_nanos) = metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos() as u64))
        .unwrap_or((0, 0));
    let size = metadata.len();
    if let Ok(cache) = untracked_count_cache().lock() {
        if let Some(cached) = cache.get(path) {
            if cached.mtime_secs == mtime_secs
                && cached.mtime_nanos == mtime_nanos
                && cached.size == size
            {
                let lines = if cached.lines < 0 {
                    None
                } else {
                    Some(cached.lines as u64)
                };
                return (lines, cached.binary);
            }
        }
    }
    let (lines, binary): (Option<u64>, bool) = if size > crate::fs::MAX_READ_BYTES as u64 {
        (None, false)
    } else {
        match std::fs::read(path) {
            Ok(bytes) => {
                let probe_end = bytes.len().min(8192);
                if crate::fs::is_binary_bytes(&bytes[..probe_end]) {
                    (None, true)
                } else {
                    let newlines = bytes.iter().filter(|b| **b == b'\n').count() as u64;
                    let trailing = if bytes.is_empty() || bytes.ends_with(b"\n") {
                        0
                    } else {
                        1
                    };
                    (Some(newlines + trailing), false)
                }
            }
            Err(_) => (None, false),
        }
    };
    if let Ok(mut cache) = untracked_count_cache().lock() {
        if cache.len() > 4096 {
            cache.clear();
        }
        cache.insert(
            path.to_path_buf(),
            UntrackedCountEntry {
                mtime_secs,
                mtime_nanos,
                size,
                lines: lines.map(|n| n as i64).unwrap_or(-1),
                binary,
            },
        );
    }
    (lines, binary)
}

/// Per-path line deltas as a side channel: staged versus HEAD and
/// worktree versus index from numstat, plus counted lines for
/// untracked files. A failing diff series degrades to no counts for
/// that series instead of failing the whole listing.
pub fn line_counts(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
) -> GitResult<Vec<LineCountEntry>> {
    let root = repo_root_for(ctx, dir)?;
    let timeout = command_timeout_ms(ctx, false);
    let head_spec = if run_git(
        ctx,
        &root,
        &["rev-parse", "--verify", "-q", "HEAD"],
        timeout,
    )
    .is_ok()
    {
        "HEAD"
    } else {
        EMPTY_TREE
    };
    let staged_rows = run_git(
        ctx,
        &root,
        &[
            "diff",
            "--cached",
            "--no-textconv",
            "--no-ext-diff",
            "--numstat",
            "-z",
            head_spec,
        ],
        timeout,
    )
    .map(|o| parse_numstat_z(&o.stdout))
    .unwrap_or_default();
    let unstaged_rows = run_git(
        ctx,
        &root,
        &["diff", "--no-textconv", "--no-ext-diff", "--numstat", "-z"],
        timeout,
    )
    .map(|o| parse_numstat_z(&o.stdout))
    .unwrap_or_default();
    let mut by_path: BTreeMap<String, LineCountEntry> = BTreeMap::new();
    for row in staged_rows {
        let entry = by_path.entry(row.path.clone()).or_insert(LineCountEntry {
            path: row.path.clone(),
            staged_additions: None,
            staged_deletions: None,
            unstaged_additions: None,
            unstaged_deletions: None,
            binary: false,
        });
        entry.staged_additions = row.additions;
        entry.staged_deletions = row.deletions;
        if row.additions.is_none() && row.deletions.is_none() {
            entry.binary = true;
        }
    }
    for row in unstaged_rows {
        let entry = by_path.entry(row.path.clone()).or_insert(LineCountEntry {
            path: row.path.clone(),
            staged_additions: None,
            staged_deletions: None,
            unstaged_additions: None,
            unstaged_deletions: None,
            binary: false,
        });
        entry.unstaged_additions = row.additions;
        entry.unstaged_deletions = row.deletions;
        if row.additions.is_none() && row.deletions.is_none() {
            entry.binary = true;
        }
    }
    // Untracked files never appear in numstat; count their lines
    // directly. Collapsed directory entries expose no single file to
    // count and are left out.
    if let Ok((_, output)) = status_output(ctx, dir, false) {
        for entry in parse_porcelain_v2_files(&output) {
            if entry.staged != "?" || entry.path.ends_with('/') {
                continue;
            }
            let (lines, binary) = count_untracked_lines(&root.join(&entry.path));
            let record = by_path.entry(entry.path.clone()).or_insert(LineCountEntry {
                path: entry.path.clone(),
                staged_additions: None,
                staged_deletions: None,
                unstaged_additions: None,
                unstaged_deletions: None,
                binary: false,
            });
            record.unstaged_additions = lines;
            record.unstaged_deletions = if lines.is_some() { Some(0) } else { None };
            record.binary = binary;
        }
    }
    Ok(by_path.into_values().collect())
}

pub fn diff_unstaged(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
    path: Option<&str>,
) -> GitResult<Vec<DiffFileView>> {
    let root = repo_root_for(ctx, dir)?;
    let timeout = command_timeout_ms(ctx, false);
    if let Some(path) = path {
        validate_repo_path(&root, path)?;
    }
    let mut args: Vec<&str> = vec![
        "diff",
        "--no-color",
        "--unified=3",
        "--no-ext-diff",
        "--no-textconv",
        "--",
    ];
    let owned;
    if let Some(path) = path {
        owned = path.to_string();
        args.push(&owned);
    }
    let out = run_git(ctx, &root, &args, timeout)?;
    let files = parse_diff_unified(&out.stdout);
    if !files.is_empty() || path.is_none() {
        return Ok(files);
    }
    let requested = path.unwrap_or("");
    // `git diff` stays silent for unmerged paths, which would leave
    // conflict-block resolution and first-conflict jumps without data.
    // Fall back to the worktree content (where the markers live) only
    // for paths the index actually reports as unmerged.
    if requested.is_empty() {
        return Ok(files);
    }
    let unmerged = run_git(
        ctx,
        &root,
        &["ls-files", "--unmerged", "--", requested],
        timeout,
    )?;
    if unmerged.stdout.trim().is_empty() {
        return Ok(files);
    }
    let bytes = match std::fs::read(root.join(requested)) {
        Ok(bytes) => bytes,
        Err(_) => return Ok(files),
    };
    if crate::fs::is_binary_bytes(&bytes[..bytes.len().min(crate::fs::MAX_READ_BYTES)]) {
        return Ok(vec![DiffFileView {
            path: requested.to_string(),
            kind: "modified".to_string(),
            hunks: Vec::new(),
            additions: 0,
            deletions: 0,
            binary: true,
            truncated: false,
        }]);
    }
    let text = String::from_utf8_lossy(&bytes);
    let total = text.lines().count();
    let lines: Vec<String> = text
        .lines()
        .take(super::types::MAX_DIFF_LINES)
        .map(|line| format!(" {line}"))
        .collect();
    Ok(vec![DiffFileView {
        path: requested.to_string(),
        kind: "modified".to_string(),
        hunks: vec![DiffHunk {
            header: "@@ conflicted worktree @@".to_string(),
            lines,
        }],
        additions: 0,
        deletions: 0,
        binary: false,
        truncated: total > super::types::MAX_DIFF_LINES,
    }])
}

pub fn diff_staged(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
    path: Option<&str>,
) -> GitResult<Vec<DiffFileView>> {
    let root = repo_root_for(ctx, dir)?;
    let timeout = command_timeout_ms(ctx, false);
    if let Some(path) = path {
        validate_repo_path(&root, path)?;
    }
    let mut args: Vec<&str> = vec![
        "diff",
        "--cached",
        "--no-color",
        "--unified=3",
        "--no-ext-diff",
        "--no-textconv",
        "--",
    ];
    let owned;
    if let Some(path) = path {
        owned = path.to_string();
        args.push(&owned);
    }
    let out = run_git(ctx, &root, &args, timeout)?;
    Ok(parse_diff_unified(&out.stdout))
}

pub fn diff_refs(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
    from: &str,
    to: &str,
    path: Option<&str>,
) -> GitResult<Vec<DiffFileView>> {
    validate_revision_token(from.trim())?;
    validate_revision_token(to.trim())?;
    let root = repo_root_for(ctx, dir)?;
    let timeout = command_timeout_ms(ctx, false);
    if let Some(path) = path {
        validate_repo_path(&root, path)?;
    }
    let range = format!("{from}...{to}");
    let mut args: Vec<&str> = vec![
        "diff",
        "--no-color",
        "--unified=3",
        "--no-ext-diff",
        "--no-textconv",
    ];
    let owned_range = range;
    args.push(&owned_range);
    args.push("--");
    let owned_path;
    if let Some(path) = path {
        owned_path = path.to_string();
        args.push(&owned_path);
    }
    let out = run_git(ctx, &root, &args, timeout)?;
    Ok(parse_diff_unified(&out.stdout))
}

/// Line attribution for one file via `git blame --porcelain`. `rev` is
/// optional and travels as a single argv element. When `contents` is
/// supplied, attribution runs against that unsaved buffer fed on
/// stdin (`--contents -`) so line numbers stay aligned with the
/// editor; oversized buffers are rejected rather than truncated,
/// which would silently misalign the attribution.
pub fn blame(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
    path: &str,
    rev: Option<&str>,
    contents: Option<&str>,
) -> GitResult<Vec<BlameLine>> {
    let root = repo_root_for(ctx, dir)?;
    validate_repo_path(&root, path)?;
    let rev = rev.map(str::trim).filter(|r| !r.is_empty());
    if let Some(rev) = rev {
        validate_revision_token(rev)?;
    }
    if let Some(contents) = contents {
        if contents.len() > crate::fs::MAX_READ_BYTES {
            return Err(GitError::Precondition(format!(
                "blame contents exceed {} bytes; save the file or split the view",
                crate::fs::MAX_READ_BYTES
            )));
        }
    }
    let timeout = command_timeout_ms(ctx, false);
    let mut args: Vec<&str> = vec!["blame", "--porcelain", "--no-textconv"];
    if contents.is_some() {
        args.push("--contents");
        args.push("-");
    }
    if let Some(rev) = rev {
        args.push(rev);
    }
    args.push("--");
    args.push(path);
    let out = match contents {
        Some(contents) => run_git_with_input(ctx, &root, &args, timeout, contents.as_bytes())?,
        None => run_git(ctx, &root, &args, timeout)?,
    };
    Ok(parse_blame_porcelain(&out.stdout))
}

/// Parse `git blame --porcelain` into per-line attribution. Boundary
/// commits (`^sha`) are stripped to the bare id; author defaults to the
/// commit id when the author stanza is absent.
pub(crate) fn parse_blame_porcelain(text: &str) -> Vec<BlameLine> {
    let mut lines = Vec::new();
    let mut commit = String::new();
    let mut author = String::new();
    let mut author_email = String::new();
    let mut summary = String::new();
    let mut timestamp = 0i64;
    for raw in text.lines() {
        if let Some(content) = raw.strip_prefix('\t') {
            let bare = commit.trim_start_matches('^');
            let line_no = lines.len() as u32 + 1;
            lines.push(BlameLine {
                short_commit: short_commit(bare),
                commit: bare.to_string(),
                author: if author.is_empty() {
                    bare.to_string()
                } else {
                    std::mem::take(&mut author)
                },
                author_email: std::mem::take(&mut author_email),
                timestamp,
                summary: summary.clone(),
                line_no,
                content: content.to_string(),
            });
            continue;
        }
        let mut parts = raw.splitn(2, ' ');
        let key = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("");
        let hex = key.trim_start_matches('^');
        if hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            commit = key.to_string();
            author.clear();
            author_email.clear();
            summary.clear();
            timestamp = 0;
        } else if key == "author" {
            author = rest.to_string();
        } else if key == "author-mail" {
            author_email = rest.trim_matches(['<', '>']).to_string();
        } else if key == "author-time" {
            timestamp = rest.parse().unwrap_or(0);
        } else if key == "summary" {
            summary = rest.to_string();
        }
    }
    lines
}
/// Normalize the `rev` parameter for blob reads. Empty means `HEAD`;
/// `:staged` addresses the index. Anything that could escape into option
/// injection or range syntax is rejected; the value travels as one argv
/// element so no shell quoting is involved.
fn normalize_blob_rev(raw: Option<&str>) -> GitResult<String> {
    let rev = raw.unwrap_or("").trim();
    if rev.is_empty() {
        return Ok("HEAD".to_string());
    }
    if rev == ":staged" || rev == ":0" {
        return Ok(":staged".to_string());
    }
    if rev.len() > 256
        || rev.contains('\0')
        || rev.contains('\n')
        || rev.starts_with('-')
        || rev.contains("..")
        || rev.contains(':')
        || rev.contains(' ')
    {
        return Err(GitError::Precondition(format!(
            "invalid git revision '{rev}'"
        )));
    }
    Ok(rev.to_string())
}

/// Full file content at one revision. Backs the diff-tab left side:
/// unstaged tabs read `HEAD`, staged tabs read `:staged` and `HEAD`,
/// commit tabs read the parent commit. Missing blobs report
/// `exists: false` instead of failing so added files degrade to hunk view.
pub fn git_file(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
    path: &str,
    rev: Option<&str>,
) -> GitResult<GitFileView> {
    let root = repo_root_for(ctx, dir)?;
    let timeout = command_timeout_ms(ctx, false);
    validate_repo_path(&root, path)?;
    let rev = normalize_blob_rev(rev)?;
    let spec = if rev == ":staged" {
        format!(":{path}")
    } else {
        format!("{rev}:{path}")
    };
    let bytes = match run_git_bytes(ctx, &root, &["show", &spec], timeout) {
        Ok(out) => out.stdout,
        Err(GitError::Command(detail))
            if detail.contains("does not exist") || detail.contains("but not in") =>
        {
            return Ok(GitFileView {
                path: path.to_string(),
                rev,
                content: String::new(),
                content_base64: None,
                size: 0,
                truncated: false,
                is_binary: false,
                exists: false,
            });
        }
        Err(other) => return Err(other),
    };
    let size = bytes.len() as u64;
    let capped = bytes.len().min(crate::fs::MAX_READ_BYTES);
    let head = &bytes[..capped];
    if crate::fs::is_binary_bytes(head) {
        let is_image = crate::fs::mime_for_path(path).starts_with("image/");
        let within_cap = bytes.len() <= capped;
        let content_base64 = if is_image && within_cap {
            Some(base64::engine::general_purpose::STANDARD.encode(head))
        } else {
            None
        };
        return Ok(GitFileView {
            path: path.to_string(),
            rev,
            content: String::new(),
            content_base64,
            size,
            truncated: is_image && !within_cap,
            is_binary: true,
            exists: true,
        });
    }
    Ok(GitFileView {
        path: path.to_string(),
        rev,
        content: String::from_utf8_lossy(head).into_owned(),
        content_base64: None,
        size,
        truncated: bytes.len() > capped,
        is_binary: false,
        exists: true,
    })
}

/// Filter parameters for the commit listing. Every field is optional;
/// validation happens before any git command runs.
#[derive(Debug, Clone, Default)]
pub struct CommitQuery {
    pub limit: u32,
    pub offset: u32,
    /// Literal, case-insensitive substring matched against subjects.
    pub search: Option<String>,
    /// Author identity substrings; a commit matches any of them.
    pub authors: Vec<String>,
    /// Branch and remote-branch names to walk; empty means no branch
    /// restriction beyond `branch_scope`.
    pub branches: Vec<String>,
    /// `all` (default), `local`, or `remote`; applied only when
    /// `branches` is empty.
    pub branch_scope: Option<String>,
    pub since_days: Option<u32>,
    /// Pathspecs (globs allowed) the commit must touch.
    pub paths: Vec<String>,
    pub first_parent: bool,
    /// Revision pinned to the front of the page when it is not already
    /// on it.
    pub pin: Option<String>,
    /// Single-file history mode: follow this repository-relative path.
    pub file: Option<String>,
    /// Inclusive line range for file history, used with `-L`.
    pub line_start: Option<u32>,
    pub line_end: Option<u32>,
}

fn load_ref_sets(
    ctx: &ApiContext,
    root: &Path,
    timeout: u64,
) -> GitResult<(HashSet<String>, HashSet<String>)> {
    let format = "%(refname)%1f%(symref)%1e";
    let out = run_git(
        ctx,
        root,
        &[
            "for-each-ref",
            &format!("--format={format}"),
            "refs/heads",
            "refs/remotes",
            "refs/tags",
        ],
        timeout,
    )?;
    let mut remote: HashSet<String> = HashSet::new();
    let mut symbolic: HashSet<String> = HashSet::new();
    for record in out.stdout.split('\u{1e}') {
        let record = record.trim();
        if record.is_empty() {
            continue;
        }
        let mut fields = record.split('\u{1f}');
        let refname = fields.next().unwrap_or("").trim();
        let symref = fields.next().unwrap_or("").trim();
        if refname.starts_with("refs/heads/") {
            continue;
        } else if let Some(short) = refname.strip_prefix("refs/remotes/") {
            if symref.is_empty() {
                remote.insert(short.to_string());
            } else {
                symbolic.insert(short.to_string());
            }
        }
    }
    Ok((remote, symbolic))
}

fn fetch_log(
    ctx: &ApiContext,
    root: &Path,
    timeout: u64,
    args: &[String],
    remote: &HashSet<String>,
    symbolic: &HashSet<String>,
) -> GitResult<Vec<CommitEntry>> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = run_git(ctx, root, &refs, timeout)?;
    Ok(parse_log_entries(&out.stdout, remote, symbolic))
}

pub fn commits(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
    query: &CommitQuery,
) -> GitResult<Vec<CommitEntry>> {
    // Validate every parameter before any git command runs so malformed
    // input never reaches the repository.
    for branch in &query.branches {
        validate_branch_ref(branch)?;
    }
    let scope = query.branch_scope.as_deref().map(str::trim);
    match scope {
        None | Some("") | Some("all") | Some("local") | Some("remote") => {}
        Some(_) => {
            return Err(GitError::Precondition(
                "branch_scope must be all, local, or remote".to_string(),
            ));
        }
    }
    if let Some(search) = &query.search {
        if search.len() > 256 || search.contains('\0') || search.contains('\n') {
            return Err(GitError::Precondition("invalid commit search".to_string()));
        }
    }
    for author in &query.authors {
        if author.trim().is_empty() || author.len() > 256 || author.contains('\0') {
            return Err(GitError::Precondition("invalid commit author".to_string()));
        }
    }
    if let Some(days) = query.since_days {
        if days == 0 || days > 36_500 {
            return Err(GitError::Precondition(
                "since_days must be within 1..=36500".to_string(),
            ));
        }
    }
    for path in &query.paths {
        validate_pathspec(path)?;
    }
    if let Some(pin) = &query.pin {
        validate_revision_token(pin.trim())?;
    }
    let file_mode = query.file.is_some();
    if file_mode && !query.paths.is_empty() {
        return Err(GitError::Precondition(
            "file history cannot combine with path filters".to_string(),
        ));
    }
    if query.line_start.is_some() != query.line_end.is_some() {
        return Err(GitError::Precondition(
            "line range needs both start and end".to_string(),
        ));
    }
    if let (Some(start), Some(end)) = (query.line_start, query.line_end) {
        if start == 0 || end < start || end - start > 100_000 {
            return Err(GitError::Precondition("invalid line range".to_string()));
        }
    }
    let root = repo_root_for(ctx, dir)?;
    if let Some(file) = &query.file {
        validate_repo_path(&root, file)?;
    }
    let timeout = command_timeout_ms(ctx, false);
    let limit = if query.limit == 0 { 50 } else { query.limit }.clamp(1, 200);
    let mut args: Vec<String> = vec![
        "log".to_string(),
        format!("--max-count={limit}"),
        format!("--skip={}", query.offset),
        "--no-color".to_string(),
    ];
    args.extend(log_format_args());
    if let Some(search) = query
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--fixed-strings".to_string());
        args.push("-i".to_string());
        args.push(format!("--grep={search}"));
    }
    for author in &query.authors {
        args.push(format!("--author={}", escape_ere_literal(author.trim())));
    }
    if let Some(days) = query.since_days {
        args.push(format!("--since={days} days ago"));
    }
    if query.first_parent {
        args.push("--first-parent".to_string());
    }
    if !query.branches.is_empty() {
        args.extend(query.branches.iter().cloned());
    } else {
        match scope {
            Some("local") => args.push("--branches".to_string()),
            Some("remote") => args.push("--remotes".to_string()),
            _ => {}
        }
    }
    let filtered = file_mode || !query.paths.is_empty();
    if let Some(file) = &query.file {
        if let (Some(start), Some(end)) = (query.line_start, query.line_end) {
            // `-L` traces the line range through renames on its own;
            // combining it with `--follow` is rejected by git.
            args.push(format!("-L{start},{end}:{file}"));
        } else {
            args.push("--follow".to_string());
            args.push("--".to_string());
            args.push(file.clone());
        }
    } else if !query.paths.is_empty() {
        args.push("--".to_string());
        args.extend(query.paths.iter().cloned());
    }
    let (remote, symbolic) = load_ref_sets(ctx, &root, timeout)?;
    let mut entries = fetch_log(ctx, &root, timeout, &args, &remote, &symbolic)?;
    if let Some(pin) = &query.pin {
        let pin = pin.trim();
        if !entries.iter().any(|entry| entry.id == pin) {
            let verify = format!("{pin}^{{commit}}");
            if run_git(
                ctx,
                &root,
                &["rev-parse", "--verify", "-q", &verify],
                timeout,
            )
            .is_err()
            {
                return Err(GitError::Precondition(format!(
                    "unknown pin revision '{pin}'"
                )));
            }
            let mut pin_args: Vec<String> = vec![
                "log".to_string(),
                "-1".to_string(),
                "--no-color".to_string(),
            ];
            pin_args.extend(log_format_args());
            pin_args.push(pin.to_string());
            let pinned = fetch_log(ctx, &root, timeout, &pin_args, &remote, &symbolic)?;
            if let Some(first) = pinned.into_iter().next() {
                if !entries.iter().any(|entry| entry.id == first.id) {
                    entries.insert(0, first);
                }
            }
        }
    }
    compute_display_parents(&mut entries, filtered);
    Ok(entries)
}

pub fn commit_files(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
    commit: &str,
) -> GitResult<Vec<CommitFileEntry>> {
    validate_revision_token(commit.trim())?;
    let root = repo_root_for(ctx, dir)?;
    let timeout = command_timeout_ms(ctx, false);
    let names = run_git(
        ctx,
        &root,
        &[
            "show",
            "--root",
            "--no-color",
            "--no-textconv",
            "--no-ext-diff",
            "--name-status",
            "-z",
            "--format=",
            commit,
        ],
        timeout,
    )?;
    let nums = run_git(
        ctx,
        &root,
        &[
            "show",
            "--root",
            "--no-color",
            "--no-textconv",
            "--no-ext-diff",
            "--numstat",
            "-z",
            "--format=",
            commit,
        ],
        timeout,
    )?;
    Ok(merge_commit_files(
        parse_name_status_z(&names.stdout),
        &parse_numstat_z(&nums.stdout),
    ))
}

const BRANCH_FORMAT: &str = "%(refname:short)%1f%(HEAD)%1f%(upstream:short)%1f%(upstream:track)%1f%(objectname)%1f%(committerdate:unix)%1f%(subject)%1f%(symref)%1e";

/// Local and remote-tracking branches in one listing. Ahead/behind
/// comes from each branch's own upstream track atom, never from HEAD;
/// symbolic remote refs (remote HEAD) are skipped by the parser.
fn branches_at(ctx: &ApiContext, root: &Path, timeout: u64) -> GitResult<Vec<BranchEntry>> {
    let local_out = run_git(
        ctx,
        root,
        &[
            "for-each-ref",
            &format!("--format={BRANCH_FORMAT}"),
            "refs/heads",
        ],
        timeout,
    )?;
    let remote_out = run_git(
        ctx,
        root,
        &[
            "for-each-ref",
            &format!("--format={BRANCH_FORMAT}"),
            "refs/remotes",
        ],
        timeout,
    )?;
    let mut entries = parse_branches(&local_out.stdout, false);
    entries.extend(parse_branches(&remote_out.stdout, true));
    if !entries.iter().any(|entry| entry.current) {
        if let Ok(current) = run_git(ctx, root, &["branch", "--show-current"], timeout) {
            let current = current.stdout.trim();
            if !current.is_empty() {
                for entry in entries.iter_mut().filter(|e| !e.remote) {
                    if entry.name == current {
                        entry.current = true;
                    }
                }
            }
        }
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.remote.cmp(&b.remote)));
    Ok(entries)
}

pub fn branches(ctx: &ApiContext, dir: Option<&std::path::Path>) -> GitResult<Vec<BranchEntry>> {
    let root = repo_root_for(ctx, dir)?;
    branches_at(ctx, &root, command_timeout_ms(ctx, false))
}

fn remotes_at(ctx: &ApiContext, root: &Path, timeout: u64) -> GitResult<Vec<RemoteEntry>> {
    let out = run_git(ctx, root, &["remote", "-v"], timeout)?;
    let mut map: std::collections::BTreeMap<String, String> = Default::default();
    for line in out.stdout.lines() {
        let mut parts = line.split_whitespace();
        let name = parts.next().unwrap_or("").to_string();
        let url = parts.next().unwrap_or("").to_string();
        let kind = parts.next().unwrap_or("");
        if name.is_empty() || kind != "(fetch)" {
            continue;
        }
        map.entry(name).or_insert(url);
    }
    let branch_out = run_git(
        ctx,
        root,
        &[
            "for-each-ref",
            "--format=%(refname:short)%1f%(symref)%1e",
            "refs/remotes",
        ],
        timeout,
    )
    .map(|o| o.stdout)
    .unwrap_or_default();
    let mut branches_by_remote: std::collections::BTreeMap<String, Vec<String>> =
        Default::default();
    for record in branch_out.split('\u{1e}') {
        let record = record.trim();
        if record.is_empty() {
            continue;
        }
        let mut fields = record.split('\u{1f}');
        let line = fields.next().unwrap_or("").trim();
        let symref = fields.next().unwrap_or("").trim();
        if line.is_empty() || !symref.is_empty() {
            continue;
        }
        if let Some((remote, rest)) = line.split_once('/') {
            branches_by_remote
                .entry(remote.to_string())
                .or_default()
                .push(rest.to_string());
        }
    }
    let mut out_entries: Vec<RemoteEntry> = map
        .into_iter()
        .map(|(name, url)| RemoteEntry {
            branches: branches_by_remote.remove(&name).unwrap_or_default(),
            name,
            url,
        })
        .collect();
    out_entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out_entries)
}

pub fn remotes(ctx: &ApiContext, dir: Option<&std::path::Path>) -> GitResult<Vec<RemoteEntry>> {
    let root = repo_root_for(ctx, dir)?;
    remotes_at(ctx, &root, command_timeout_ms(ctx, true))
}

fn tags_at(ctx: &ApiContext, root: &Path, timeout: u64) -> GitResult<Vec<TagEntry>> {
    let format = "%(refname:short)%1f%(objectname)%1f%(*objectname)%1f%(*committerdate:unix)%1f%(committerdate:unix)%1f%(subject)%1e";
    let out = run_git(
        ctx,
        root,
        &["for-each-ref", &format!("--format={format}"), "refs/tags"],
        timeout,
    )?;
    Ok(parse_tags(&out.stdout))
}

pub fn tags(ctx: &ApiContext, dir: Option<&std::path::Path>) -> GitResult<Vec<TagEntry>> {
    let root = repo_root_for(ctx, dir)?;
    tags_at(ctx, &root, command_timeout_ms(ctx, false))
}

fn stash_list_at(ctx: &ApiContext, root: &Path, timeout: u64) -> GitResult<Vec<StashEntry>> {
    let out = run_git(
        ctx,
        root,
        &["stash", "list", "--format=%H%x1f%ct%x1f%gs%x1f%gd"],
        timeout,
    )?;
    Ok(parse_stash_list(&out.stdout))
}

pub fn stash_list(ctx: &ApiContext, dir: Option<&std::path::Path>) -> GitResult<Vec<StashEntry>> {
    let root = repo_root_for(ctx, dir)?;
    stash_list_at(ctx, &root, command_timeout_ms(ctx, false))
}

pub fn submodule_status(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
) -> GitResult<Vec<SubmoduleEntry>> {
    let root = repo_root_for(ctx, dir)?;
    let timeout = command_timeout_ms(ctx, false);
    let out = run_git(ctx, &root, &["submodule", "status"], timeout);
    let output = match out {
        Ok(o) => o.stdout,
        Err(_) => return Ok(Vec::new()),
    };
    let mut entries = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let commit = parts
            .next()
            .unwrap_or("")
            .trim_start_matches([' ', '-', '+', 'U'])
            .to_string();
        let path = parts.next().unwrap_or("").to_string();
        if path.is_empty() {
            continue;
        }
        entries.push(SubmoduleEntry {
            path,
            commit: short_commit(&commit),
            status: "tracked".to_string(),
        });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

fn worktrees_at(ctx: &ApiContext, root: &Path, timeout: u64) -> GitResult<Vec<WorktreeEntry>> {
    let out = run_git(ctx, root, &["worktree", "list", "--porcelain"], timeout);
    let output = match out {
        Ok(o) => o.stdout,
        Err(_) => return Ok(Vec::new()),
    };
    let mut entries = Vec::new();
    let mut path = String::new();
    let mut branch = String::new();
    let mut commit = String::new();
    let mut bare = false;
    let flush = |path: &mut String,
                 branch: &mut String,
                 commit: &mut String,
                 bare: &mut bool,
                 entries: &mut Vec<WorktreeEntry>| {
        if path.is_empty() {
            return;
        }
        entries.push(WorktreeEntry {
            path: std::mem::take(path),
            branch: std::mem::take(branch),
            commit: short_commit(&std::mem::take(commit)),
            bare: std::mem::replace(bare, false),
        });
    };
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("worktree ") {
            flush(&mut path, &mut branch, &mut commit, &mut bare, &mut entries);
            path = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("HEAD ") {
            commit = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("branch ") {
            branch = rest.trim().trim_start_matches("refs/heads/").to_string();
        } else if line.trim() == "bare" {
            bare = true;
        } else if line.trim() == "detached" {
            branch = "(detached)".to_string();
        }
    }
    flush(&mut path, &mut branch, &mut commit, &mut bare, &mut entries);
    Ok(entries)
}

pub fn worktrees(ctx: &ApiContext, dir: Option<&std::path::Path>) -> GitResult<Vec<WorktreeEntry>> {
    let root = repo_root_for(ctx, dir)?;
    worktrees_at(ctx, &root, command_timeout_ms(ctx, false))
}

fn recent_branch_checkouts(ctx: &ApiContext, root: &Path, timeout: u64) -> GitResult<Vec<String>> {
    let out = run_git(
        ctx,
        root,
        &["reflog", "show", "HEAD", "--format=%gs", "-n", "100"],
        timeout,
    )?;
    Ok(parse_recent_branch_checkouts(&out.stdout))
}

struct LogIdentityRow {
    name: String,
    email: String,
    timestamp: i64,
    committer_email: String,
    subject: String,
}

fn recent_log_identities(
    ctx: &ApiContext,
    root: &Path,
    timeout: u64,
) -> GitResult<Vec<LogIdentityRow>> {
    let format = "--format=%an%x1f%ae%x1f%at%x1f%ce%x1f%s";
    let out = run_git(ctx, root, &["log", format, "--max-count=200"], timeout)?;
    let mut rows = Vec::new();
    for line in out.stdout.lines() {
        let fields: Vec<&str> = line.split('\u{1f}').collect();
        if fields.len() < 5 {
            continue;
        }
        rows.push(LogIdentityRow {
            name: fields[0].trim().to_string(),
            email: fields[1].trim().to_string(),
            timestamp: fields[2].trim().parse().unwrap_or(0),
            committer_email: fields[3].trim().to_string(),
            subject: fields[4].trim().to_string(),
        });
    }
    Ok(rows)
}

fn message_template(ctx: &ApiContext, root: &Path, timeout: u64) -> GitResult<Option<String>> {
    const TEMPLATE_CAP_BYTES: u64 = 64 * 1024;
    let configured = run_git(ctx, root, &["config", "--get", "commit.template"], timeout)
        .ok()
        .map(|o| o.stdout.trim().to_string())
        .filter(|v| !v.is_empty());
    let candidate: Option<PathBuf> = match configured {
        Some(value) => {
            let path = Path::new(&value);
            if path.is_absolute() {
                if !path.starts_with(root) {
                    return Err(GitError::Precondition(
                        "commit.template points outside the repository".to_string(),
                    ));
                }
                Some(path.to_path_buf())
            } else {
                Some(validate_repo_path(root, &value)?)
            }
        }
        None => {
            let fallback = root.join(".gitmessage");
            if fallback.is_file() {
                Some(fallback)
            } else {
                None
            }
        }
    };
    let Some(candidate) = candidate else {
        return Ok(None);
    };
    let mut file = match std::fs::File::open(&candidate) {
        Ok(file) => file,
        Err(_) => return Ok(None),
    };
    let mut buf = Vec::new();
    let _ = file.by_ref().take(TEMPLATE_CAP_BYTES).read_to_end(&mut buf);
    Ok(Some(String::from_utf8_lossy(&buf).trim_end().to_string()))
}

fn take_section<T>(
    errors: &mut BTreeMap<String, String>,
    key: &str,
    result: GitResult<T>,
) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(err) => {
            errors.insert(key.to_string(), err.to_string());
            None
        }
    }
}

/// Assemble the low-frequency reference sets in one pass under a
/// single deadline. Each section runs with the remaining budget; a
/// failed section is recorded in `errors` under its key and serves
/// its empty default.
pub fn refs_summary(ctx: &ApiContext, dir: Option<&std::path::Path>) -> GitResult<RefsSummary> {
    let root = repo_root_for(ctx, dir)?;
    let budget = command_timeout_ms(ctx, false);
    let deadline = Instant::now() + Duration::from_millis(budget.max(1));
    let remaining = |deadline: Instant| -> u64 {
        deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, u128::from(u64::MAX)) as u64
    };
    let mut errors: BTreeMap<String, String> = BTreeMap::new();
    let branches = take_section(
        &mut errors,
        "branches",
        branches_at(ctx, &root, remaining(deadline)),
    )
    .unwrap_or_default();
    let tags = take_section(
        &mut errors,
        "tags",
        tags_at(ctx, &root, remaining(deadline)),
    )
    .unwrap_or_default();
    let remotes = take_section(
        &mut errors,
        "remotes",
        remotes_at(ctx, &root, remaining(deadline)),
    )
    .unwrap_or_default();
    let stash = take_section(
        &mut errors,
        "stash",
        stash_list_at(ctx, &root, remaining(deadline)),
    )
    .unwrap_or_default();
    let worktrees = take_section(
        &mut errors,
        "worktrees",
        worktrees_at(ctx, &root, remaining(deadline)),
    )
    .unwrap_or_default();
    let recent_branches = take_section(
        &mut errors,
        "recent_branches",
        recent_branch_checkouts(ctx, &root, remaining(deadline)),
    )
    .unwrap_or_default();
    let identities = recent_log_identities(ctx, &root, remaining(deadline));
    let (recent_authors, my_messages) = match identities {
        Ok(rows) => {
            let mut authors: Vec<AuthorEntry> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for row in &rows {
                let key = if row.email.is_empty() {
                    row.name.to_lowercase()
                } else {
                    row.email.to_lowercase()
                };
                if seen.insert(key) {
                    authors.push(AuthorEntry {
                        name: row.name.clone(),
                        email: row.email.clone(),
                        last_timestamp: row.timestamp,
                    });
                    if authors.len() >= 20 {
                        break;
                    }
                }
            }
            let messages = match user_email(ctx, &root, remaining(deadline)) {
                Some(mine) => {
                    let mut out: Vec<String> = Vec::new();
                    for row in &rows {
                        let is_mine = row.email.eq_ignore_ascii_case(&mine)
                            || row.committer_email.eq_ignore_ascii_case(&mine);
                        if is_mine && !row.subject.is_empty() && !out.contains(&row.subject) {
                            out.push(row.subject.clone());
                            if out.len() >= 50 {
                                break;
                            }
                        }
                    }
                    out
                }
                None => Vec::new(),
            };
            (authors, messages)
        }
        Err(err) => {
            errors.insert("recent_authors".to_string(), err.to_string());
            (Vec::new(), Vec::new())
        }
    };
    let message_template = take_section(
        &mut errors,
        "message_template",
        message_template(ctx, &root, remaining(deadline)),
    )
    .flatten();
    Ok(RefsSummary {
        branches,
        tags,
        remotes,
        stash,
        worktrees,
        recent_branches,
        recent_authors,
        my_messages,
        message_template,
        errors,
    })
}

/// Discover repository roots from a request directory: the nearest
/// enclosing root plus every root found scanning downward. The scan
/// is pure directory probing (no git commands), never follows
/// symlinks, skips dependency and build directories, and stays
/// within visited/result caps.
pub fn discover(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
    depth: u32,
) -> GitResult<DiscoverView> {
    if depth > 8 {
        return Err(GitError::Precondition(
            "discovery depth exceeds server cap 8".to_string(),
        ));
    }
    let start = validated_request_dir(ctx, dir)?;
    let boundary = ctx
        .user_git_config()
        .and_then(|config| config.repo_root.as_deref())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let current_root = find_repo_root(&start, boundary.as_deref());
    let effective_depth = depth.min(4);
    const MAX_VISITED_DIRS: usize = 512;
    const MAX_ROOTS: usize = 64;
    let mut roots: Vec<PathBuf> = Vec::new();
    if is_repo_dir(&start) {
        roots.push(start.clone());
    }
    let mut queue: VecDeque<(PathBuf, u32)> = VecDeque::new();
    queue.push_back((start.clone(), 0));
    let mut visited = 0usize;
    while let Some((current, level)) = queue.pop_front() {
        if visited >= MAX_VISITED_DIRS || roots.len() >= MAX_ROOTS {
            break;
        }
        visited += 1;
        let entries = match std::fs::read_dir(&current) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        children.sort();
        for child in children {
            if roots.len() >= MAX_ROOTS {
                break;
            }
            let file_type = match std::fs::symlink_metadata(&child) {
                Ok(metadata) => metadata.file_type(),
                Err(_) => continue,
            };
            if file_type.is_symlink() || !file_type.is_dir() {
                continue;
            }
            let Some(name) = child.file_name().map(|n| n.to_string_lossy().to_string()) else {
                continue;
            };
            if name == ".git" {
                continue;
            }
            if is_repo_dir(&child) {
                roots.push(child.clone());
            }
            if level < effective_depth && name != "target" && name != "node_modules" {
                queue.push_back((child, level + 1));
            }
        }
    }
    roots.sort();
    roots.dedup();
    Ok(DiscoverView {
        current_root: current_root.map(|p| p.to_string_lossy().to_string()),
        roots: roots
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect(),
    })
}

/// Name of the branch HEAD is attached to; detached HEAD is a
/// precondition failure naming the remedy.
pub(crate) fn current_branch_name(
    ctx: &ApiContext,
    root: &Path,
    timeout: u64,
) -> GitResult<String> {
    let out = run_git(ctx, root, &["rev-parse", "--abbrev-ref", "HEAD"], timeout)?;
    let name = out.stdout.trim().to_string();
    if name.is_empty() || name == "HEAD" {
        return Err(GitError::Precondition(
            "detached HEAD: name a branch explicitly".to_string(),
        ));
    }
    Ok(name)
}

pub(crate) fn upstream_short(
    ctx: &ApiContext,
    root: &Path,
    timeout: u64,
    branch: &str,
) -> Option<String> {
    let reference = format!("{branch}@{{upstream}}");
    let out = run_git(
        ctx,
        root,
        &["rev-parse", "--abbrev-ref", reference.as_str()],
        timeout,
    )
    .ok()?;
    let value = out.stdout.trim().to_string();
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PushTarget {
    pub remote: String,
    pub branch: String,
    pub upstream: Option<String>,
    pub set_upstream: bool,
}

fn config_first_value(ctx: &ApiContext, root: &Path, timeout: u64, key: &str) -> Option<String> {
    let out = run_git(ctx, root, &["config", "--get", key], timeout).ok()?;
    let value = out.stdout.trim().to_string();
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

/// Resolve where a push of the target branch would go: an explicit
/// remote wins, then the upstream's remote, then `remote.pushDefault`,
/// then `origin`. Upstream is set unless the branch already tracks
/// one or the remote carries configured push refspecs (for example
/// review refs), which govern the destination instead.
pub(crate) fn resolve_push_target(
    ctx: &ApiContext,
    root: &Path,
    timeout: u64,
    remote_param: Option<&str>,
    branch_param: Option<&str>,
) -> GitResult<PushTarget> {
    if let Some(remote) = remote_param {
        validate_remote_name(remote)?;
    }
    if let Some(branch) = branch_param {
        validate_branch_ref(branch)?;
    }
    let branch = match branch_param {
        Some(branch) => branch.trim().to_string(),
        None => current_branch_name(ctx, root, timeout)?,
    };
    let upstream = upstream_short(ctx, root, timeout, &branch);
    let upstream_remote = upstream.as_deref().and_then(|u| {
        if u.contains('/') {
            u.split('/').next().map(str::to_string)
        } else {
            None
        }
    });
    let remote = remote_param
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(str::to_string)
        .or_else(|| upstream_remote.clone())
        .or_else(|| config_first_value(ctx, root, timeout, "remote.pushDefault"))
        .unwrap_or_else(|| "origin".to_string());
    validate_remote_name(&remote)?;
    let has_push_refspec = run_git(
        ctx,
        root,
        &["config", "--get-all", &format!("remote.{remote}.push")],
        timeout,
    )
    .map(|o| o.stdout.lines().any(|l| !l.trim().is_empty()))
    .unwrap_or(false);
    Ok(PushTarget {
        set_upstream: upstream.is_none() && !has_push_refspec,
        remote,
        branch,
        upstream,
    })
}

/// Commits a push would send. With an upstream (or an existing
/// remote-tracking ref) the range is that ref against the branch;
/// otherwise the branch history itself, capped like a log page.
pub fn push_preview(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
    remote: Option<&str>,
    branch: Option<&str>,
) -> GitResult<Vec<CommitEntry>> {
    let root = repo_root_for(ctx, dir)?;
    let timeout = command_timeout_ms(ctx, false);
    let target = resolve_push_target(ctx, &root, timeout, remote, branch)?;
    let range = if let Some(upstream) = &target.upstream {
        format!("{upstream}..{}", target.branch)
    } else {
        let remote_ref = format!("refs/remotes/{}/{}", target.remote, target.branch);
        let verify = format!("{remote_ref}^{{commit}}");
        if run_git(
            ctx,
            &root,
            &["rev-parse", "--verify", "-q", &verify],
            timeout,
        )
        .is_ok()
        {
            format!("{remote_ref}..{}", target.branch)
        } else {
            target.branch.clone()
        }
    };
    let mut args: Vec<String> = vec![
        "log".to_string(),
        "--max-count=50".to_string(),
        "--no-color".to_string(),
    ];
    args.extend(log_format_args());
    args.push(range);
    let (remote_set, symbolic) = load_ref_sets(ctx, &root, timeout)?;
    fetch_log(ctx, &root, timeout, &args, &remote_set, &symbolic)
}

pub fn reflog(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
    limit: u32,
) -> GitResult<Vec<ReflogEntry>> {
    let root = repo_root_for(ctx, dir)?;
    let timeout = command_timeout_ms(ctx, false);
    let limit = limit.clamp(1, 200).to_string();
    let out = run_git(
        ctx,
        &root,
        &[
            "reflog",
            &format!("-n{limit}"),
            "--format=%H%x1f%h%x1f%gD%x1f%gs%x1f%ct",
        ],
        timeout,
    )?;
    let mut entries = Vec::new();
    for line in out.stdout.lines() {
        let fields: Vec<&str> = line.split('\u{001f}').collect();
        if fields.len() < 5 {
            continue;
        }
        let id = fields[0].trim().to_string();
        if id.is_empty() {
            continue;
        }
        entries.push(ReflogEntry {
            id: id.clone(),
            short_id: fields[1].trim().to_string(),
            selector: fields[2].trim().to_string(),
            message: fields[3].trim().to_string(),
            timestamp: fields[4].trim().parse().unwrap_or(0),
        });
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::{normalize_blob_rev, parse_blame_porcelain};

    #[test]
    fn blob_rev_defaults_to_head() {
        assert_eq!(normalize_blob_rev(None).unwrap(), "HEAD");
        assert_eq!(normalize_blob_rev(Some("")).unwrap(), "HEAD");
        assert_eq!(normalize_blob_rev(Some("  ")).unwrap(), "HEAD");
    }

    #[test]
    fn blob_rev_accepts_index_alias() {
        assert_eq!(normalize_blob_rev(Some(":staged")).unwrap(), ":staged");
        assert_eq!(normalize_blob_rev(Some(":0")).unwrap(), ":staged");
    }

    #[test]
    fn blob_rev_accepts_commits_and_ancestry() {
        assert_eq!(normalize_blob_rev(Some("abc1234")).unwrap(), "abc1234");
        assert_eq!(normalize_blob_rev(Some("HEAD~1")).unwrap(), "HEAD~1");
        assert_eq!(normalize_blob_rev(Some("main")).unwrap(), "main");
    }

    #[test]
    fn blame_porcelain_attributes_lines() {
        let text = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 1 1 1\nauthor Ada\nauthor-time 1700000000\n\tfirst\nbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb 2 2 1\nauthor Bo\nauthor-time 1700000100\n\tsecond\n";
        let lines = parse_blame_porcelain(text);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].line_no, 1);
        assert_eq!(lines[0].author, "Ada");
        assert_eq!(lines[0].timestamp, 1700000000);
        assert_eq!(lines[0].short_commit, "aaaaaaa");
        assert_eq!(lines[1].content, "second");
    }

    #[test]
    fn blame_porcelain_strips_boundary_markers() {
        let text = "^cccccccccccccccccccccccccccccccccccccccc 1 1 1\n\tuncommitted\n";
        let lines = parse_blame_porcelain(text);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].commit, "cccccccccccccccccccccccccccccccccccccccc");
        assert_eq!(lines[0].author, "cccccccccccccccccccccccccccccccccccccccc");
    }

    #[test]
    fn blob_rev_rejects_injection_shapes() {
        for raw in [
            "--upload-pack=t",
            "a..b",
            "a....b",
            "HEAD:other",
            "a b",
            "a\0b",
            "a\nb",
        ] {
            assert!(normalize_blob_rev(Some(raw)).is_err(), "{raw}");
        }
    }
}
