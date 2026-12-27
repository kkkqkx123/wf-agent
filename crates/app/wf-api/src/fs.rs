use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::infra::context::ApiContext;

pub const MAX_READ_BYTES: usize = 2 * 1024 * 1024;
const BINARY_PROBE_BYTES: usize = 8192;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsFileContent {
    pub path: String,
    pub content: String,
    pub size: u64,
    pub truncated: bool,
    pub is_binary: bool,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsStat {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: Option<i64>,
    pub is_binary: Option<bool>,
    pub hash: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum FsError {
    #[error("validation error: {0}")]
    Validation(String),
    #[error("user git is not enabled; set user_git.enabled=true with repo_root")]
    NotEnabled,
    #[error("workspace is not initialized: {0}")]
    NotInitialized(String),
    #[error("path escapes the workspace: {0}")]
    PathEscape(String),
    #[error("filesystem entry not found: {0}")]
    NotFound(String),
    #[error("filesystem entry already exists: {0}")]
    AlreadyExists(String),
    #[error("filesystem conflict: {0}")]
    Conflict(String),
    #[error("path is a directory: {0}")]
    IsDirectory(String),
    #[error("path is not a directory: {0}")]
    NotDirectory(String),
    #[error("file too large: {0}")]
    TooLarge(String),
    #[error("filesystem error: {0}")]
    Io(String),
}

pub type FsResult<T> = Result<T, FsError>;

impl From<FsError> for crate::ApiError {
    fn from(err: FsError) -> Self {
        match &err {
            FsError::Validation(_) | FsError::PathEscape(_) | FsError::TooLarge(_) => {
                crate::ApiError::Validation(err.to_string())
            }
            FsError::NotInitialized(_) | FsError::NotFound(_) => crate::ApiError::NotFound {
                entity_type: "workspace-fs".to_string(),
                id: err.to_string(),
            },
            FsError::AlreadyExists(_) | FsError::Conflict(_) | FsError::NotEnabled => {
                crate::ApiError::Conflict(err.to_string())
            }
            FsError::IsDirectory(_) | FsError::NotDirectory(_) => {
                crate::ApiError::Validation(err.to_string())
            }
            FsError::Io(_) => crate::ApiError::execution(err.to_string()),
        }
    }
}

/// Resolve the workspace root from an explicit request directory. The
/// directory comes from the validated request scope; it must be an
/// absolute existing directory. A missing directory is a request error,
/// never a silent fallback: there is no server-side default workspace.
/// The domain kill-switch still applies, so a disabled or unconfigured
/// user domain denies workspace access even with an explicit directory.
pub fn workspace_root_for(ctx: &ApiContext, dir: Option<&Path>) -> FsResult<PathBuf> {
    let Some(dir) = dir else {
        return Err(FsError::Validation(
            "request directory is required".to_string(),
        ));
    };
    let enabled = ctx
        .user_git_config()
        .map(|config| config.enabled)
        .unwrap_or(false);
    if !enabled {
        return Err(FsError::NotEnabled);
    }
    if !dir.is_absolute() {
        return Err(FsError::PathEscape(
            "request directory must be absolute".to_string(),
        ));
    }
    if !dir.is_dir() {
        return Err(FsError::NotInitialized(format!(
            "no workspace at {}",
            dir.display()
        )));
    }
    Ok(dir.to_path_buf())
}

pub fn validate_fs_path(root: &Path, path: &str) -> FsResult<PathBuf> {
    if path.len() > 1024 {
        return Err(FsError::PathEscape(
            "path must be 1..=1024 chars".to_string(),
        ));
    }
    if path.is_empty() {
        return Ok(root.to_path_buf());
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Err(FsError::PathEscape(
            "absolute paths are rejected".to_string(),
        ));
    }
    for component in path.split('/') {
        if component == ".." {
            return Err(FsError::PathEscape(format!(
                "path escapes the workspace: {path}"
            )));
        }
    }
    if path.contains('\\') || path.contains('\0') {
        return Err(FsError::PathEscape(
            "path contains illegal characters".to_string(),
        ));
    }
    let joined = root.join(path);
    let normalized = normalize_join(root, &joined);
    if normalized != *root && !normalized.starts_with(root) {
        return Err(FsError::PathEscape(format!(
            "path escapes the workspace: {path}"
        )));
    }
    enforce_symlink_containment(root, &normalized, path)?;
    Ok(normalized)
}

fn normalize_join(root: &Path, joined: &Path) -> PathBuf {
    let mut out = PathBuf::from(root);
    if let Ok(rel) = joined.strip_prefix(root) {
        for component in rel.components() {
            match component {
                Component::ParentDir => {
                    out.pop();
                }
                Component::CurDir => {}
                other => out.push(other.as_os_str()),
            }
        }
    }
    out
}

fn canonical_root(root: &Path) -> PathBuf {
    root.canonicalize().unwrap_or_else(|_| root.to_path_buf())
}

fn enforce_symlink_containment(root: &Path, normalized: &Path, display: &str) -> FsResult<()> {
    let canonical = canonical_root(root);
    let check_target = if normalized.exists() {
        normalized
            .canonicalize()
            .map_err(|e| FsError::Io(format!("failed to resolve {display}: {e}")))?
    } else if let Some(parent) = normalized.parent() {
        if parent.exists() {
            let canonical_parent = parent
                .canonicalize()
                .map_err(|e| FsError::Io(format!("failed to resolve parent of {display}: {e}")))?;
            if !canonical_parent.starts_with(&canonical) {
                return Err(FsError::PathEscape(format!(
                    "path escapes the workspace: {display}"
                )));
            }
            return Ok(());
        } else {
            return Ok(());
        }
    } else {
        return Ok(());
    };
    if !check_target.starts_with(&canonical) {
        return Err(FsError::PathEscape(format!(
            "path escapes the workspace: {display}"
        )));
    }
    Ok(())
}

use base64::Engine as _;

fn base64_encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn base64_decode(input: &str) -> Result<Vec<u8>, base64::DecodeError> {
    base64::engine::general_purpose::STANDARD.decode(input.trim())
}

fn relative_path(root: &Path, absolute: &Path) -> String {
    if absolute == root {
        return String::new();
    }
    absolute
        .strip_prefix(root)
        .map(|rel| rel.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default()
}

pub(crate) fn file_hash(bytes: &[u8]) -> String {
    wf_checkpoint::file::util::sha256_hex(bytes)
}

fn modified_ms(metadata: &std::fs::Metadata) -> Option<i64> {
    metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_millis().min(i64::MAX as u128)) as i64)
}

pub(crate) fn is_binary_bytes(bytes: &[u8]) -> bool {
    let probe = &bytes[..bytes.len().min(BINARY_PROBE_BYTES)];
    probe.contains(&0)
}

fn entry_of(root: &Path, absolute: &Path) -> FsResult<FsEntry> {
    let metadata = std::fs::symlink_metadata(absolute)
        .map_err(|_| FsError::NotFound(relative_path(root, absolute)))?;
    let file_type = metadata.file_type();
    let is_dir = file_type.is_dir();
    let name = absolute
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let size = if is_dir { 0 } else { metadata.len() };
    Ok(FsEntry {
        name,
        path: relative_path(root, absolute),
        is_dir,
        size,
        modified_ms: modified_ms(&metadata),
    })
}

pub fn list_dir(ctx: &ApiContext, dir: Option<&Path>, path: &str) -> FsResult<Vec<FsEntry>> {
    let root = workspace_root_for(ctx, dir)?;
    let absolute = validate_fs_path(&root, path)?;
    let metadata =
        std::fs::symlink_metadata(&absolute).map_err(|_| FsError::NotFound(path.to_string()))?;
    if !metadata.file_type().is_dir() {
        return Err(FsError::NotDirectory(path.to_string()));
    }
    let mut entries = Vec::new();
    let read_dir =
        std::fs::read_dir(&absolute).map_err(|e| FsError::Io(format!("list {path}: {e}")))?;
    for child in read_dir {
        let child = child.map_err(|e| FsError::Io(format!("list {path}: {e}")))?;
        let child_path = child.path();
        let canonical = canonical_root(&root);
        if let Ok(resolved) = child_path.canonicalize() {
            if !resolved.starts_with(&canonical) {
                continue;
            }
        }
        let Ok(entry) = entry_of(&root, &child_path) else {
            continue;
        };
        entries.push(entry);
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(entries)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsTreeEntry {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsTreeResult {
    pub entries: Vec<FsTreeEntry>,
    pub truncated: bool,
}

pub const FS_TREE_DEFAULT_DEPTH: u32 = 6;
pub const FS_TREE_MAX_DEPTH: u32 = 12;
pub const FS_TREE_DEFAULT_LIMIT: usize = 2000;
pub const FS_TREE_MAX_LIMIT: usize = 5000;

const FS_TREE_SKIPPED_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist",
    ".svelte-kit",
    "__pycache__",
];

fn tree_skip_dir(name: &str) -> bool {
    FS_TREE_SKIPPED_DIRS.contains(&name)
}

/// Read-only recursive listing for the command palette file index. Shares
/// path validation with the single-level listing and never reads contents.
pub fn list_tree(
    ctx: &ApiContext,
    dir: Option<&Path>,
    base: &str,
    max_depth: Option<u32>,
    max_entries: Option<usize>,
) -> FsResult<FsTreeResult> {
    let depth = max_depth
        .unwrap_or(FS_TREE_DEFAULT_DEPTH)
        .clamp(1, FS_TREE_MAX_DEPTH);
    let limit = max_entries
        .unwrap_or(FS_TREE_DEFAULT_LIMIT)
        .clamp(1, FS_TREE_MAX_LIMIT);
    let root = workspace_root_for(ctx, dir)?;
    let base_absolute = validate_fs_path(&root, base)?;
    let metadata = std::fs::symlink_metadata(&base_absolute)
        .map_err(|_| FsError::NotFound(base.to_string()))?;
    if !metadata.file_type().is_dir() {
        return Err(FsError::NotDirectory(base.to_string()));
    }
    let canonical = canonical_root(&root);
    let mut entries = Vec::new();
    let mut truncated = false;
    let mut stack: Vec<(PathBuf, u32)> = vec![(base_absolute, 0)];
    while let Some((dir, level)) = stack.pop() {
        if level >= depth {
            continue;
        }
        let read_dir =
            std::fs::read_dir(&dir).map_err(|e| FsError::Io(format!("list tree: {e}")))?;
        let mut children: Vec<PathBuf> = Vec::new();
        for child in read_dir {
            let child = child.map_err(|e| FsError::Io(format!("list tree: {e}")))?;
            children.push(child.path());
        }
        children.sort_by(|a, b| {
            let an = a.file_name().map(|n| n.to_string_lossy().to_lowercase());
            let bn = b.file_name().map(|n| n.to_string_lossy().to_lowercase());
            an.cmp(&bn).then_with(|| a.cmp(b))
        });
        for child_path in children {
            if entries.len() >= limit {
                truncated = true;
                break;
            }
            if let Ok(resolved) = child_path.canonicalize() {
                if !resolved.starts_with(&canonical) {
                    continue;
                }
            }
            let Ok(entry) = entry_of(&root, &child_path) else {
                continue;
            };
            if entry.is_dir && tree_skip_dir(&entry.name) {
                continue;
            }
            entries.push(FsTreeEntry {
                path: entry.path.clone(),
                is_dir: entry.is_dir,
                size: entry.size,
            });
            if entries.len() >= limit {
                truncated = true;
                break;
            }
            if entry.is_dir {
                stack.push((child_path, level + 1));
            }
        }
        if truncated {
            break;
        }
    }
    Ok(FsTreeResult { entries, truncated })
}

pub fn stat_path(ctx: &ApiContext, dir: Option<&Path>, path: &str) -> FsResult<FsStat> {
    let root = workspace_root_for(ctx, dir)?;
    let absolute = validate_fs_path(&root, path)?;
    let metadata =
        std::fs::symlink_metadata(&absolute).map_err(|_| FsError::NotFound(path.to_string()))?;
    let is_dir = metadata.file_type().is_dir();
    let size = if is_dir { 0 } else { metadata.len() };
    let is_binary = if is_dir {
        None
    } else {
        let probe = read_probe(&absolute)?;
        Some(is_binary_bytes(&probe))
    };
    let hash = if is_dir {
        None
    } else {
        let bytes =
            std::fs::read(&absolute).map_err(|e| FsError::Io(format!("read {path}: {e}")))?;
        Some(file_hash(&bytes))
    };
    Ok(FsStat {
        path: path.to_string(),
        is_dir,
        size,
        modified_ms: modified_ms(&metadata),
        is_binary,
        hash,
    })
}

fn read_probe(absolute: &Path) -> FsResult<Vec<u8>> {
    use std::io::Read;
    let mut file =
        std::fs::File::open(absolute).map_err(|e| FsError::Io(format!("open file: {e}")))?;
    let mut buf = vec![0u8; BINARY_PROBE_BYTES];
    let n = file
        .read(&mut buf)
        .map_err(|e| FsError::Io(format!("read file: {e}")))?;
    buf.truncate(n);
    Ok(buf)
}

pub fn read_file(ctx: &ApiContext, dir: Option<&Path>, path: &str) -> FsResult<FsFileContent> {
    if path.is_empty() {
        return Err(FsError::IsDirectory("(workspace root)".to_string()));
    }
    let root = workspace_root_for(ctx, dir)?;
    let absolute = validate_fs_path(&root, path)?;
    let metadata =
        std::fs::symlink_metadata(&absolute).map_err(|_| FsError::NotFound(path.to_string()))?;
    if metadata.file_type().is_dir() {
        return Err(FsError::IsDirectory(path.to_string()));
    }
    if metadata.len() > MAX_READ_BYTES as u64 {
        return Err(FsError::TooLarge(format!(
            "{path} is {} bytes, limit is {MAX_READ_BYTES}",
            metadata.len()
        )));
    }
    let bytes = std::fs::read(&absolute).map_err(|e| FsError::Io(format!("read {path}: {e}")))?;
    if bytes.len() > MAX_READ_BYTES {
        return Err(FsError::TooLarge(format!(
            "{path} exceeds {MAX_READ_BYTES} bytes"
        )));
    }
    let hash = file_hash(&bytes);
    if is_binary_bytes(&bytes) {
        return Ok(FsFileContent {
            path: path.to_string(),
            content: String::new(),
            size: bytes.len() as u64,
            truncated: false,
            is_binary: true,
            hash,
        });
    }
    let content = String::from_utf8(bytes.clone())
        .map_err(|_| FsError::Io(format!("{path} is not valid UTF-8")))?;
    let truncated = content.len() > MAX_READ_BYTES;
    Ok(FsFileContent {
        path: path.to_string(),
        content,
        size: bytes.len() as u64,
        truncated,
        is_binary: false,
        hash,
    })
}


/// Enforce the `human_editable` flag of matching directory policies. The
/// helper runs after path validation: a policy root that covers the target
/// path and declares `human_editable = false` rejects human-facing writes.
fn ensure_human_writable(ctx: &ApiContext, path: &str) -> FsResult<()> {
    let normalized = wf_types::config::file_scope::normalize_scope_path(path);
    let registry = crate::workflow::directory_policy::DirectoryPolicyRegistry::load(ctx);
    for policy in registry.policies() {
        if policy.human_editable {
            continue;
        }
        let root = wf_types::config::file_scope::normalize_scope_path(&policy.root);
        if wf_types::config::file_scope::scope_path_contains(&root, &normalized) {
            return Err(FsError::Validation(format!(
                "directory policy '{}' makes '{}' read-only for human edits",
                policy.id, path
            )));
        }
    }
    Ok(())
}

pub fn write_file(
    ctx: &ApiContext,
    dir: Option<&Path>,
    path: &str,
    content: &str,
    expected_hash: Option<&str>,
) -> FsResult<FsFileContent> {
    if path.is_empty() {
        return Err(FsError::IsDirectory("(workspace root)".to_string()));
    }
    if content.len() > MAX_READ_BYTES {
        return Err(FsError::TooLarge(format!(
            "content exceeds {MAX_READ_BYTES} bytes"
        )));
    }
    let root = workspace_root_for(ctx, dir)?;
    let absolute = validate_fs_path(&root, path)?;
    ensure_human_writable(ctx, path)?;
    if let Ok(metadata) = std::fs::symlink_metadata(&absolute) {
        if metadata.file_type().is_dir() {
            return Err(FsError::IsDirectory(path.to_string()));
        }
        if let Some(expected) = expected_hash {
            let current =
                std::fs::read(&absolute).map_err(|e| FsError::Io(format!("read {path}: {e}")))?;
            let actual = file_hash(&current);
            if actual != expected {
                return Err(FsError::Conflict(format!(
                    "{path} changed on disk; expected {expected}, found {actual}"
                )));
            }
        }
    } else if expected_hash.is_some() {
        return Err(FsError::NotFound(path.to_string()));
    }
    if let Some(parent) = absolute.parent() {
        std::fs::create_dir_all(parent).map_err(|e| FsError::Io(format!("create parent: {e}")))?;
        let canonical = canonical_root(&root);
        let resolved_parent = parent
            .canonicalize()
            .map_err(|e| FsError::Io(format!("resolve parent: {e}")))?;
        if !resolved_parent.starts_with(&canonical) {
            return Err(FsError::PathEscape(format!(
                "path escapes the workspace: {path}"
            )));
        }
    }
    let bytes = content.as_bytes();
    write_atomic(&absolute, bytes)?;
    Ok(FsFileContent {
        path: path.to_string(),
        content: content.to_string(),
        size: bytes.len() as u64,
        truncated: false,
        is_binary: false,
        hash: file_hash(bytes),
    })
}

fn write_atomic(absolute: &Path, bytes: &[u8]) -> FsResult<()> {
    let parent = absolute
        .parent()
        .ok_or_else(|| FsError::Io("cannot resolve parent directory".to_string()))?;
    let temp = parent.join(format!(
        ".wf-write-{}-{}.tmp",
        std::process::id(),
        wf_common::now()
    ));
    std::fs::write(&temp, bytes).map_err(|e| FsError::Io(format!("write temp file: {e}")))?;
    std::fs::rename(&temp, absolute).map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        FsError::Io(format!("replace file: {e}"))
    })?;
    Ok(())
}

pub fn create_entry(
    ctx: &ApiContext,
    dir: Option<&Path>,
    path: &str,
    is_dir: bool,
) -> FsResult<FsEntry> {
    if path.is_empty() {
        return Err(FsError::AlreadyExists("(workspace root)".to_string()));
    }
    let root = workspace_root_for(ctx, dir)?;
    let absolute = validate_fs_path(&root, path)?;
    ensure_human_writable(ctx, path)?;
    if absolute.exists() {
        return Err(FsError::AlreadyExists(path.to_string()));
    }
    if let Some(parent) = absolute.parent() {
        if !parent.exists() {
            return Err(FsError::NotFound(
                parent
                    .strip_prefix(&root)
                    .map(|r| r.to_string_lossy().to_string())
                    .unwrap_or_default(),
            ));
        }
        if !parent.is_dir() {
            return Err(FsError::NotDirectory(path.to_string()));
        }
    }
    if is_dir {
        std::fs::create_dir(&absolute).map_err(|e| FsError::Io(format!("create dir: {e}")))?;
    } else {
        std::fs::write(&absolute, b"").map_err(|e| FsError::Io(format!("create file: {e}")))?;
    }
    entry_of(&root, &absolute)
}

pub fn delete_entry(ctx: &ApiContext, dir: Option<&Path>, path: &str) -> FsResult<()> {
    if path.is_empty() {
        return Err(FsError::Validation(
            "workspace root cannot be deleted".to_string(),
        ));
    }
    let root = workspace_root_for(ctx, dir)?;
    let absolute = validate_fs_path(&root, path)?;
    let metadata =
        std::fs::symlink_metadata(&absolute).map_err(|_| FsError::NotFound(path.to_string()))?;
    if metadata.file_type().is_dir() {
        std::fs::remove_dir_all(&absolute).map_err(|e| FsError::Io(format!("delete dir: {e}")))?;
    } else {
        std::fs::remove_file(&absolute).map_err(|e| FsError::Io(format!("delete file: {e}")))?;
    }
    Ok(())
}

pub fn rename_entry(
    ctx: &ApiContext,
    dir: Option<&Path>,
    from: &str,
    to: &str,
) -> FsResult<FsEntry> {
    if from.is_empty() || to.is_empty() {
        return Err(FsError::Validation(
            "source and destination must be non-empty".to_string(),
        ));
    }
    let root = workspace_root_for(ctx, dir)?;
    let absolute_from = validate_fs_path(&root, from)?;
    let absolute_to = validate_fs_path(&root, to)?;
    ensure_human_writable(ctx, from)?;
    ensure_human_writable(ctx, to)?;
    if !absolute_from.exists() {
        return Err(FsError::NotFound(from.to_string()));
    }
    if absolute_to.exists() {
        return Err(FsError::AlreadyExists(to.to_string()));
    }
    if let Some(parent) = absolute_to.parent() {
        if !parent.exists() {
            return Err(FsError::NotFound(to.to_string()));
        }
    }
    std::fs::rename(&absolute_from, &absolute_to)
        .map_err(|e| FsError::Io(format!("rename {from} to {to}: {e}")))?;
    entry_of(&root, &absolute_to)
}

pub fn mime_for_path(path: &str) -> String {
    let lower = path.to_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "json" => "application/json",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" | "cjs" => "text/javascript",
        "ts" | "tsx" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "txt" | "log" | "rs" | "py" | "go" | "toml" | "yaml" | "yml" | "sh" | "sql" | "xml" => {
            "text/plain"
        }
        _ => "application/octet-stream",
    }
    .to_string()
}

/// Server-side recursive copy used by the IDE clipboard. Byte-level copy so
/// binary files work; pre-scans totals and removes a partially created
/// target on failure instead of leaving a half-written tree.
pub fn copy_entry(ctx: &ApiContext, dir: Option<&Path>, from: &str, to: &str) -> FsResult<FsEntry> {
    if from.is_empty() || to.is_empty() {
        return Err(FsError::Validation(
            "source and destination must be non-empty".to_string(),
        ));
    }
    if from == to {
        return Err(FsError::Validation(
            "source and destination match".to_string(),
        ));
    }
    if to.starts_with(&format!("{from}/")) {
        return Err(FsError::Validation(
            "cannot copy a directory into itself".to_string(),
        ));
    }
    let root = workspace_root_for(ctx, dir)?;
    let absolute_from = validate_fs_path(&root, from)?;
    let absolute_to = validate_fs_path(&root, to)?;
    ensure_human_writable(ctx, to)?;
    let source_meta = std::fs::symlink_metadata(&absolute_from)
        .map_err(|_| FsError::NotFound(from.to_string()))?;
    if source_meta.file_type().is_symlink() {
        return Err(FsError::Validation(format!(
            "refusing symlink copy: {from}"
        )));
    }
    if absolute_to.exists() {
        return Err(FsError::AlreadyExists(to.to_string()));
    }
    let Some(parent) = absolute_to.parent() else {
        return Err(FsError::Validation("destination has no parent".to_string()));
    };
    if !parent.exists() {
        return Err(FsError::NotFound(to.to_string()));
    }
    if !parent.is_dir() {
        return Err(FsError::NotDirectory(to.to_string()));
    }
    if source_meta.file_type().is_dir() {
        let plan = plan_copy_dir(&absolute_from, 0)?;
        if plan.files > FS_COPY_MAX_FILES {
            return Err(FsError::TooLarge(format!(
                "copy exceeds {FS_COPY_MAX_FILES} files"
            )));
        }
        if plan.total_bytes > FS_COPY_MAX_TOTAL_BYTES {
            return Err(FsError::TooLarge(format!(
                "copy exceeds {} bytes",
                FS_COPY_MAX_TOTAL_BYTES
            )));
        }
        let outcome = copy_dir_all(&absolute_from, &absolute_to);
        if outcome.is_err() {
            let _ = std::fs::remove_dir_all(&absolute_to);
            outcome?;
        }
    } else {
        if source_meta.len() > FS_COPY_MAX_FILE_BYTES {
            return Err(FsError::TooLarge(format!(
                "{from} is {} bytes, copy limit is {FS_COPY_MAX_FILE_BYTES}",
                source_meta.len()
            )));
        }
        std::fs::copy(&absolute_from, &absolute_to)
            .map_err(|e| FsError::Io(format!("copy {from} to {to}: {e}")))?;
    }
    entry_of(&root, &absolute_to)
}

struct CopyPlan {
    files: usize,
    total_bytes: u64,
}

fn plan_copy_dir(dir: &Path, depth: usize) -> FsResult<CopyPlan> {
    if depth > FS_COPY_MAX_DEPTH {
        return Err(FsError::TooLarge(format!(
            "copy exceeds depth {FS_COPY_MAX_DEPTH}"
        )));
    }
    let mut plan = CopyPlan {
        files: 0,
        total_bytes: 0,
    };
    let read_dir =
        std::fs::read_dir(dir).map_err(|e| FsError::Io(format!("scan copy source: {e}")))?;
    for child in read_dir {
        let child = child.map_err(|e| FsError::Io(format!("scan copy source: {e}")))?;
        let meta = child
            .metadata()
            .map_err(|e| FsError::Io(format!("scan copy source: {e}")))?;
        if meta.file_type().is_symlink() {
            return Err(FsError::Validation("refusing symlink copy".to_string()));
        }
        if meta.is_dir() {
            let sub = plan_copy_dir(&child.path(), depth + 1)?;
            plan.files += sub.files;
            plan.total_bytes += sub.total_bytes;
        } else {
            if meta.len() > FS_COPY_MAX_FILE_BYTES {
                return Err(FsError::TooLarge(format!(
                    "copy file exceeds {FS_COPY_MAX_FILE_BYTES} bytes"
                )));
            }
            plan.files += 1;
            plan.total_bytes += meta.len();
        }
        if plan.files > FS_COPY_MAX_FILES || plan.total_bytes > FS_COPY_MAX_TOTAL_BYTES {
            break;
        }
    }
    Ok(plan)
}

fn copy_dir_all(source: &Path, target: &Path) -> FsResult<()> {
    std::fs::create_dir(target).map_err(|e| FsError::Io(format!("create copy target: {e}")))?;
    let read_dir =
        std::fs::read_dir(source).map_err(|e| FsError::Io(format!("copy directory: {e}")))?;
    for child in read_dir {
        let child = child.map_err(|e| FsError::Io(format!("copy directory: {e}")))?;
        let file_name = child.file_name();
        let dest = target.join(file_name);
        let file_type = child
            .file_type()
            .map_err(|e| FsError::Io(format!("copy directory: {e}")))?;
        if file_type.is_dir() {
            copy_dir_all(&child.path(), &dest)?;
        } else if file_type.is_symlink() {
            return Err(FsError::Validation("refusing symlink copy".to_string()));
        } else {
            std::fs::copy(child.path(), &dest)
                .map_err(|e| FsError::Io(format!("copy file: {e}")))?;
        }
    }
    Ok(())
}

/// Raw bytes for download, base64-encoded to reuse the JSON envelope.
/// Binary-safe; no UTF-8 conversion and no truncation beyond the size cap.
pub fn read_raw(ctx: &ApiContext, dir: Option<&Path>, path: &str) -> FsResult<FsRawContent> {
    if path.is_empty() {
        return Err(FsError::IsDirectory("(workspace root)".to_string()));
    }
    let root = workspace_root_for(ctx, dir)?;
    let absolute = validate_fs_path(&root, path)?;
    let metadata =
        std::fs::symlink_metadata(&absolute).map_err(|_| FsError::NotFound(path.to_string()))?;
    if metadata.file_type().is_dir() {
        return Err(FsError::IsDirectory(path.to_string()));
    }
    if metadata.len() > MAX_READ_BYTES as u64 {
        return Err(FsError::TooLarge(format!(
            "{path} is {} bytes, limit is {MAX_READ_BYTES}",
            metadata.len()
        )));
    }
    let bytes = std::fs::read(&absolute).map_err(|e| FsError::Io(format!("read {path}: {e}")))?;
    if bytes.len() > MAX_READ_BYTES {
        return Err(FsError::TooLarge(format!(
            "{path} exceeds {MAX_READ_BYTES} bytes"
        )));
    }
    let filename = absolute
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string());
    Ok(FsRawContent {
        path: path.to_string(),
        filename,
        mime: mime_for_path(path),
        size: bytes.len() as u64,
        content_base64: base64_encode(&bytes),
    })
}

/// Binary-safe upload. Base64 keeps the JSON envelope; the write itself is
/// atomic and reuses workspace containment checks. Existing paths require
/// explicit overwrite.
pub fn upload_bytes(
    ctx: &ApiContext,
    dir: Option<&Path>,
    path: &str,
    content_base64: &str,
    overwrite: bool,
) -> FsResult<FsEntry> {
    if path.is_empty() {
        return Err(FsError::IsDirectory("(workspace root)".to_string()));
    }
    let bytes = base64_decode(content_base64)
        .map_err(|e| FsError::Validation(format!("invalid base64 upload: {e}")))?;
    if bytes.len() > MAX_READ_BYTES {
        return Err(FsError::TooLarge(format!(
            "upload exceeds {MAX_READ_BYTES} bytes"
        )));
    }
    let root = workspace_root_for(ctx, dir)?;
    let absolute = validate_fs_path(&root, path)?;
    ensure_human_writable(ctx, path)?;
    if let Ok(meta) = std::fs::symlink_metadata(&absolute) {
        if meta.file_type().is_dir() {
            return Err(FsError::IsDirectory(path.to_string()));
        }
        if !overwrite {
            return Err(FsError::AlreadyExists(path.to_string()));
        }
    }
    let Some(parent) = absolute.parent() else {
        return Err(FsError::Validation("upload path has no parent".to_string()));
    };
    if !parent.exists() {
        return Err(FsError::NotFound(format!("parent of {path} is missing")));
    }
    if !parent.is_dir() {
        return Err(FsError::NotDirectory(path.to_string()));
    }
    write_atomic(&absolute, &bytes)?;
    entry_of(&root, &absolute)
}

pub const FS_SEARCH_DEFAULT_LIMIT: usize = 100;
pub const FS_SEARCH_MAX_LIMIT: usize = 300;
pub const FS_SEARCH_MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Recursive copy guardrails. Single files reuse the read limit so text and
/// binary copies share one ceiling; totals stay small enough to avoid a
/// half-written tree on failure (the target is removed on error).
pub const FS_COPY_MAX_FILE_BYTES: u64 = MAX_READ_BYTES as u64;
pub const FS_COPY_MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024;
pub const FS_COPY_MAX_FILES: usize = 500;
pub const FS_COPY_MAX_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsRawContent {
    pub path: String,
    pub filename: String,
    pub mime: String,
    pub size: u64,
    pub content_base64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsSearchMatch {
    pub path: String,
    pub line: usize,
    pub column: Option<usize>,
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsSearchResult {
    pub matches: Vec<FsSearchMatch>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsReplaceFile {
    pub path: String,
    pub replacements: usize,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsReplaceSkipped {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsReplaceResult {
    pub files: Vec<FsReplaceFile>,
    pub skipped: Vec<FsReplaceSkipped>,
    /// Total number of individual substitutions across all files.
    pub total: usize,
}

fn match_include(path: &str, patterns: &[glob::Pattern]) -> bool {
    if patterns.is_empty() {
        return true;
    }
    patterns.iter().any(|p| p.matches(path))
}

fn compile_search_patterns(include: Option<&str>) -> FsResult<Vec<glob::Pattern>> {
    let Some(raw) = include else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim().trim_start_matches("./");
        if trimmed.is_empty() {
            continue;
        }
        match glob::Pattern::new(trimmed) {
            Ok(pattern) => out.push(pattern),
            Err(e) => return Err(FsError::Validation(format!("invalid include pattern: {e}"))),
        }
    }
    Ok(out)
}

/// Search knobs for [`search_files`]: the query plus its matching and
/// paging options. Grouped so the entry point stays within the argument
/// limit and callers name every option at the construction site.
#[derive(Debug, Clone, Copy)]
pub struct FsSearchOptions<'a> {
    pub query: &'a str,
    pub base: &'a str,
    pub include: Option<&'a str>,
    pub case_sensitive: bool,
    pub is_regex: bool,
    pub whole_word: bool,
    pub offset: usize,
    pub max_results: Option<usize>,
}

/// Build the matching regex shared by search and replace so both interpret
/// literal / regex / whole-word / case flags identically.
fn compile_search_regex(
    query: &str,
    case_sensitive: bool,
    is_regex: bool,
    whole_word: bool,
) -> FsResult<regex::Regex> {
    let needle = query.trim();
    if needle.is_empty() {
        return Err(FsError::Validation(
            "search query must not be empty".to_string(),
        ));
    }
    if needle.len() > 512 {
        return Err(FsError::Validation(
            "search query exceeds 512 bytes".to_string(),
        ));
    }
    let mut pattern = if is_regex {
        needle.to_string()
    } else {
        regex::escape(needle)
    };
    if whole_word {
        pattern = format!(r"\b(?:{pattern})\b");
    }
    let pattern = if case_sensitive {
        pattern
    } else {
        format!("(?i){pattern}")
    };
    regex::Regex::new(&pattern)
        .map_err(|e| FsError::Validation(format!("invalid search pattern: {e}")))
}

/// Read-only content search over the workspace. Never reads file contents
/// into the response beyond truncated preview lines.
pub fn search_files(
    ctx: &ApiContext,
    dir: Option<&Path>,
    options: FsSearchOptions<'_>,
) -> FsResult<FsSearchResult> {
    let FsSearchOptions {
        query,
        base,
        include,
        case_sensitive,
        is_regex,
        whole_word,
        offset,
        max_results,
    } = options;
    let needle = query.trim();
    let regex = compile_search_regex(needle, case_sensitive, is_regex, whole_word)?;
    let limit = max_results
        .unwrap_or(FS_SEARCH_DEFAULT_LIMIT)
        .clamp(1, FS_SEARCH_MAX_LIMIT);
    let includes = compile_search_patterns(include)?;
    let root = workspace_root_for(ctx, dir)?;
    let base_absolute = validate_fs_path(&root, base)?;
    let metadata = std::fs::symlink_metadata(&base_absolute)
        .map_err(|_| FsError::NotFound(base.to_string()))?;
    if !metadata.file_type().is_dir() {
        return Err(FsError::NotDirectory(base.to_string()));
    }
    let canonical = canonical_root(&root);
    let mut matches = Vec::new();
    let mut collected: usize = 0;
    let mut truncated = false;
    let mut stack = vec![base_absolute];
    while let Some(dir) = stack.pop() {
        if matches.len() >= limit {
            truncated = true;
            break;
        }
        let read_dir =
            std::fs::read_dir(&dir).map_err(|e| FsError::Io(format!("search directory: {e}")))?;
        let mut children: Vec<PathBuf> = Vec::new();
        for child in read_dir {
            let child = child.map_err(|e| FsError::Io(format!("search directory: {e}")))?;
            children.push(child.path());
        }
        children.sort();
        for child_path in children {
            if matches.len() >= limit {
                truncated = true;
                break;
            }
            if let Ok(resolved) = child_path.canonicalize() {
                if !resolved.starts_with(&canonical) {
                    continue;
                }
            }
            let Ok(entry) = entry_of(&root, &child_path) else {
                continue;
            };
            if entry.is_dir {
                if tree_skip_dir(&entry.name) {
                    continue;
                }
                stack.push(child_path);
                continue;
            }
            if entry.size > FS_SEARCH_MAX_FILE_BYTES {
                continue;
            }
            if !match_include(&entry.path, &includes) {
                continue;
            }
            let probe = read_probe(&child_path)?;
            if is_binary_bytes(&probe) {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&child_path) else {
                continue;
            };
            for (index, line) in content.lines().enumerate() {
                if matches.len() >= limit {
                    truncated = true;
                    break;
                }
                let Some(found) = regex.find(line) else {
                    continue;
                };
                if matches.len() + collected < offset {
                    collected += 1;
                    continue;
                }
                let preview = if line.len() > 500 {
                    format!("{} [truncated]", &line[..500])
                } else {
                    line.to_string()
                };
                matches.push(FsSearchMatch {
                    path: entry.path.clone(),
                    line: index + 1,
                    column: Some(found.start() + 1),
                    preview,
                });
            }
        }
    }
    Ok(FsSearchResult { matches, truncated })
}

/// Replacement knobs for [`replace_files`]. Mirrors search matching flags and
/// adds the replacement text plus a dry-run switch.
#[derive(Debug, Clone, Copy)]
pub struct FsReplaceOptions<'a> {
    pub query: &'a str,
    pub replacement: &'a str,
    pub base: &'a str,
    pub include: Option<&'a str>,
    pub case_sensitive: bool,
    pub is_regex: bool,
    pub whole_word: bool,
    pub dry_run: bool,
    /// 1-based line and column of a single match to replace. When both are
    /// set, only that occurrence is replaced and `base` must be one file.
    pub target_line: Option<usize>,
    pub target_column: Option<usize>,
}

/// Replace matched text across the files covered by `base`. `base` may be a
/// directory (whole workspace subtree) or a single file (one match row).
///
/// Matching reuses [`compile_search_regex`] so replace and search agree on
/// what constitutes a hit. Each file is rewritten atomically through
/// [`write_file`] with the hash read moments earlier, so a concurrent edit
/// surfaces as a conflict entry instead of a lost update. In literal mode the
/// replacement is escaped to avoid `$` being read as a capture reference;
/// regex mode keeps `$1`-style captures.
pub fn replace_files(
    ctx: &ApiContext,
    dir: Option<&Path>,
    options: FsReplaceOptions<'_>,
) -> FsResult<FsReplaceResult> {
    let FsReplaceOptions {
        query,
        replacement,
        base,
        include,
        case_sensitive,
        is_regex,
        whole_word,
        dry_run,
        target_line,
        target_column,
    } = options;
    if replacement.len() > MAX_READ_BYTES {
        return Err(FsError::Validation(
            "replacement exceeds maximum size".to_string(),
        ));
    }
    let regex = compile_search_regex(query, case_sensitive, is_regex, whole_word)?;
    let replacement = if is_regex {
        replacement.to_string()
    } else {
        replacement.replace('$', "$$")
    };
    let includes = compile_search_patterns(include)?;
    let root = workspace_root_for(ctx, dir)?;
    let base_absolute = validate_fs_path(&root, base)?;
    let metadata = std::fs::symlink_metadata(&base_absolute)
        .map_err(|_| FsError::NotFound(base.to_string()))?;

    let files: Vec<(String, PathBuf)> = if metadata.file_type().is_dir() {
        let canonical = canonical_root(&root);
        let mut out = Vec::new();
        let mut stack = vec![base_absolute];
        while let Some(dir) = stack.pop() {
            let read_dir = std::fs::read_dir(&dir)
                .map_err(|e| FsError::Io(format!("replace directory: {e}")))?;
            let mut children: Vec<PathBuf> = Vec::new();
            for child in read_dir {
                children.push(
                    child
                        .map_err(|e| FsError::Io(format!("replace directory: {e}")))?
                        .path(),
                );
            }
            children.sort();
            for child_path in children {
                if let Ok(resolved) = child_path.canonicalize() {
                    if !resolved.starts_with(&canonical) {
                        continue;
                    }
                }
                let Ok(entry) = entry_of(&root, &child_path) else {
                    continue;
                };
                if entry.is_dir {
                    if tree_skip_dir(&entry.name) {
                        continue;
                    }
                    stack.push(child_path);
                    continue;
                }
                if entry.size > FS_SEARCH_MAX_FILE_BYTES {
                    continue;
                }
                if !match_include(&entry.path, &includes) {
                    continue;
                }
                out.push((entry.path, child_path));
            }
        }
        out
    } else {
        let entry = entry_of(&root, &base_absolute)?;
        if !match_include(&entry.path, &includes) {
            Vec::new()
        } else {
            vec![(entry.path, base_absolute)]
        }
    };

    let mut result = FsReplaceResult {
        files: Vec::new(),
        skipped: Vec::new(),
        total: 0,
    };
    for (path, absolute) in files {
        ensure_human_writable(ctx, &path)?;
        let probe = match read_probe(&absolute) {
            Ok(bytes) => bytes,
            Err(_) => {
                result.skipped.push(FsReplaceSkipped {
                    path,
                    reason: "unreadable".to_string(),
                });
                continue;
            }
        };
        if is_binary_bytes(&probe) {
            result.skipped.push(FsReplaceSkipped {
                path,
                reason: "binary".to_string(),
            });
            continue;
        }
        let bytes = match std::fs::read(&absolute) {
            Ok(bytes) => bytes,
            Err(_) => {
                result.skipped.push(FsReplaceSkipped {
                    path,
                    reason: "unreadable".to_string(),
                });
                continue;
            }
        };
        let hash = file_hash(&bytes);
        let content = match String::from_utf8(bytes) {
            Ok(content) => content,
            Err(_) => {
                result.skipped.push(FsReplaceSkipped {
                    path,
                    reason: "not-utf8".to_string(),
                });
                continue;
            }
        };
        let (count, updated) = match (target_line, target_column) {
            (Some(line_no), Some(col)) if line_no >= 1 && col >= 1 => {
                // Single-occurrence mode: replace the match beginning at the
                // reported 1-based line/column, leaving all others intact.
                let mut rebuilt = String::with_capacity(content.len());
                let mut replaced = 0usize;
                for (idx, line) in content.split_inclusive('\n').enumerate() {
                    if idx + 1 == line_no && replaced == 0 {
                        let mut start = (col - 1).min(line.len());
                        // find_at requires a char boundary; walk back if the
                        // reported column landed mid-codepoint.
                        while start > 0 && !line.is_char_boundary(start) {
                            start -= 1;
                        }
                        if let Some(found) = regex.find(&line[start..]) {
                            let match_start = found.start() + start;
                            let match_end = found.end() + start;
                            let matched = &line[match_start..match_end];
                            let mut expanded = String::new();
                            match regex.captures(matched) {
                                Some(caps) => caps.expand(replacement.as_str(), &mut expanded),
                                None => expanded.push_str(replacement.as_str()),
                            }
                            rebuilt.push_str(&line[..match_start]);
                            rebuilt.push_str(&expanded);
                            rebuilt.push_str(&line[match_end..]);
                            replaced = 1;
                            continue;
                        }
                    }
                    rebuilt.push_str(line);
                }
                (replaced, rebuilt)
            }
            _ => {
                let count = regex.find_iter(&content).count();
                (
                    count,
                    regex
                        .replace_all(&content, replacement.as_str())
                        .into_owned(),
                )
            }
        };
        if count == 0 {
            continue;
        }
        if dry_run {
            result.total += count;
            result.files.push(FsReplaceFile {
                path,
                replacements: count,
                hash,
            });
            continue;
        }
        match write_file(ctx, dir, &path, &updated, Some(&hash)) {
            Ok(saved) => {
                result.total += count;
                result.files.push(FsReplaceFile {
                    path,
                    replacements: count,
                    hash: saved.hash,
                });
            }
            Err(err) => {
                result.skipped.push(FsReplaceSkipped {
                    path,
                    reason: err.to_string(),
                });
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn fs_path_validation_matches_git_rules() {
        let root = Path::new("/repo");
        assert!(validate_fs_path(root, "").is_ok());
        assert!(validate_fs_path(root, "src/main.rs").is_ok());
        assert!(validate_fs_path(root, "/etc/passwd").is_err());
        assert!(validate_fs_path(root, "../secret").is_err());
        assert!(validate_fs_path(root, "a/../../b").is_err());
        assert!(validate_fs_path(root, "a\\b").is_err());
        assert!(validate_fs_path(root, "a\0b").is_err());
    }

    #[test]
    fn binary_detection_uses_nul_probe() {
        assert!(is_binary_bytes(b"hello\0world"));
        assert!(!is_binary_bytes(b"hello world\n"));
        assert!(!is_binary_bytes(b""));
    }

    #[test]
    fn file_hash_is_stable_hex() {
        let first = file_hash(b"hello");
        let second = file_hash(b"hello");
        assert_eq!(first, second);
        assert_eq!(first.len(), 64);
        assert_ne!(first, file_hash(b"world"));
    }
}
