//! Workspace-level coordination for independent parallel sessions: session
//! presence, file observation baselines and conflict notices, command
//! resource locks and optional worktree management.
//!
//! The coordinator is keyed by a canonical workspace root. Process-wide
//! callers obtain the shared instance through [`WorkspaceCoordinator::for_workspace`];
//! embedded tests can create an isolated instance with [`WorkspaceCoordinator::isolated`].
//! Locks additionally use operating-system file locks under the workspace
//! coordination directory so separate processes exclude each other.

mod files;
mod locks;
mod session;
mod worktree;

use std::collections::{HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dashmap::DashMap;
use tokio::sync::broadcast;
use wf_common::lock::{lock_ok, read_ok, write_ok};
use wf_types::workspace_collaboration::{
    FileConflictMode, FileConflictNotice, WorkspaceChangeSummary, WorkspaceCollaborationConfig,
    WorkspaceCoordinatorEvent, WorkspaceSessionInfo,
};

use crate::event::CheckpointEvent;
use crate::FileCheckpointManager;

pub use files::PreflightOutcome;
pub use locks::{LockFinish, ResourceLockGuard, ResourceLockRequest, WorkspaceLockError};
pub use worktree::{
    cleanup_worktree, create_session_worktree, default_worktree_root, promote_worktree_patch,
    worktree_diff_patch, worktree_status, WorktreeCleanupOutcome, WorktreeDiffSummary,
    WorktreeError, WorktreeFileStatus, WorktreePromoteOutcome,
};

const EVENT_CAPACITY: usize = 256;
const MAX_RECENT_CONFLICTS: usize = 256;
const MAX_RECENT_CHANGES: usize = 512;
const MAX_LAST_WRITERS: usize = 2048;
const CHECKPOINT_WRITE_DEDUP_WINDOW_MS: i64 = 2_000;

/// Shared process-wide coordinator registry keyed by canonical root.
fn registry() -> &'static DashMap<PathBuf, WorkspaceCoordinator> {
    static REGISTRY: OnceLock<DashMap<PathBuf, WorkspaceCoordinator>> = OnceLock::new();
    REGISTRY.get_or_init(DashMap::new)
}

#[derive(Debug, Clone)]
pub(crate) struct FileObservation {
    pub(crate) hash: String,
    pub(crate) size: u64,
    pub(crate) mtime_ms: Option<i64>,
    pub(crate) recorded_at: i64,
    pub(crate) snapshot_id: Option<String>,
}

/// Public snapshot of an execution's observed file baseline.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct WorkspaceFileObservation {
    pub path: String,
    pub hash: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime_ms: Option<i64>,
    pub recorded_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct LastWriter {
    pub(crate) execution_id: String,
    pub(crate) session_id: Option<String>,
    pub(crate) actor: Option<String>,
    pub(crate) tool: Option<String>,
    pub(crate) hash: Option<String>,
    pub(crate) timestamp: i64,
    pub(crate) snapshot_id: Option<String>,
}

/// One conflict detection record returned by coordinator queries.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct WorkspaceConflictRecord {
    pub notice: FileConflictNotice,
    pub execution_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub mode: FileConflictMode,
    pub detected_at: i64,
}

pub(crate) type FileConflictRecord = WorkspaceConflictRecord;

#[derive(Debug, Clone)]
pub(crate) struct SessionEntry {
    pub(crate) info: WorkspaceSessionInfo,
    pub(crate) registered_at: i64,
    pub(crate) active: bool,
    /// Implicit sessions back ad-hoc executions without an owning session and
    /// are removed as soon as their last execution finishes.
    pub(crate) implicit: bool,
}

pub(crate) struct WorkspaceInner {
    pub(crate) root: PathBuf,
    pub(crate) config: RwLock<WorkspaceCollaborationConfig>,
    pub(crate) coordination_dir: PathBuf,
    pub(crate) checkpoint: RwLock<Option<FileCheckpointManager>>,
    pub(crate) sessions: DashMap<String, SessionEntry>,
    pub(crate) execution_owner: DashMap<String, String>,
    pub(crate) observations: DashMap<String, DashMap<PathBuf, FileObservation>>,
    pub(crate) last_writers: DashMap<PathBuf, LastWriter>,
    pub(crate) conflicts: Mutex<VecDeque<FileConflictRecord>>,
    pub(crate) reported_conflicts: Mutex<HashSet<String>>,
    pub(crate) lock_table: Mutex<locks::LockTable>,
    pub(crate) epoch: AtomicU64,
    pub(crate) changes: Mutex<VecDeque<(u64, WorkspaceChangeSummary)>>,
    pub(crate) events: broadcast::Sender<WorkspaceCoordinatorEvent>,
    pub(crate) heartbeat_started: std::sync::atomic::AtomicBool,
}

/// Cloneable workspace coordinator handle.
#[derive(Clone)]
pub struct WorkspaceCoordinator {
    pub(crate) inner: Arc<WorkspaceInner>,
}

impl std::fmt::Debug for WorkspaceCoordinator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceCoordinator")
            .field("root", &self.inner.root)
            .field("coordination_dir", &self.inner.coordination_dir)
            .finish()
    }
}

impl PartialEq for WorkspaceCoordinator {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl Eq for WorkspaceCoordinator {}

impl WorkspaceCoordinator {
    /// Get the process-wide coordinator for `root`, creating it with `config`
    /// when absent. The latest config replaces the stored one so runtime
    /// reloads take effect without breaking shared identity.
    pub fn for_workspace(root: impl AsRef<Path>, config: WorkspaceCollaborationConfig) -> Self {
        let root = normalize_workspace_root(root.as_ref());
        if let Some(existing) = registry().get(&root) {
            existing.set_config(config);
            return existing.clone();
        }
        match registry().entry(root.clone()) {
            dashmap::mapref::entry::Entry::Occupied(entry) => {
                let existing = entry.get().clone();
                existing.set_config(config);
                existing
            }
            dashmap::mapref::entry::Entry::Vacant(entry) => {
                let coordinator = Self::build(root, config);
                entry.insert(coordinator.clone());
                coordinator
            }
        }
    }

    /// Look up an already registered coordinator for `root` without creating
    /// one. Engines use this so tools only gain coordination when a host
    /// attached it for that workspace.
    pub fn lookup(root: impl AsRef<Path>) -> Option<Self> {
        let root = normalize_workspace_root(root.as_ref());
        registry().get(&root).map(|entry| entry.clone())
    }

    /// Look up the coordinator owning `path`: exact root match first, otherwise
    /// the longest registered workspace root that is an ancestor of `path`.
    /// This keeps nested session directories attached to their workspace
    /// coordinator when the checkpoint layer is disabled or unavailable.
    pub fn lookup_for_path(path: impl AsRef<Path>) -> Option<Self> {
        let normalized = normalize_workspace_root(path.as_ref());
        if let Some(exact) = registry().get(&normalized) {
            return Some(exact.clone());
        }
        let mut best: Option<(PathBuf, WorkspaceCoordinator)> = None;
        for entry in registry().iter() {
            let root = entry.key();
            if normalized.starts_with(root)
                && best
                    .as_ref()
                    .is_none_or(|(current, _)| root.as_os_str().len() > current.as_os_str().len())
            {
                best = Some((root.clone(), entry.value().clone()));
            }
        }
        best.map(|(_, coordinator)| coordinator)
    }

    /// Every workspace root with a live coordinator in this process.
    pub fn known_workspaces() -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = registry().iter().map(|entry| entry.key().clone()).collect();
        roots.sort();
        roots
    }

    /// Create an isolated coordinator not registered process-wide. Used by
    /// tests and embedded embedders that own their coordinator explicitly.
    pub fn isolated(root: impl AsRef<Path>, config: WorkspaceCollaborationConfig) -> Self {
        Self::build(normalize_workspace_root(root.as_ref()), config)
    }

    fn build(root: PathBuf, config: WorkspaceCollaborationConfig) -> Self {
        let coordination_dir = resolve_coordination_dir(&root);
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        Self {
            inner: Arc::new(WorkspaceInner {
                root,
                config: RwLock::new(config),
                coordination_dir,
                checkpoint: RwLock::new(None),
                sessions: DashMap::new(),
                execution_owner: DashMap::new(),
                observations: DashMap::new(),
                last_writers: DashMap::new(),
                conflicts: Mutex::new(VecDeque::new()),
                reported_conflicts: Mutex::new(HashSet::new()),
                lock_table: Mutex::new(locks::LockTable::default()),
                epoch: AtomicU64::new(1),
                changes: Mutex::new(VecDeque::new()),
                events,
                heartbeat_started: std::sync::atomic::AtomicBool::new(false),
            }),
        }
    }

    pub fn workspace_root(&self) -> &Path {
        &self.inner.root
    }

    pub fn coordination_dir(&self) -> &Path {
        &self.inner.coordination_dir
    }

    pub fn config(&self) -> WorkspaceCollaborationConfig {
        read_ok(self.inner.config.read()).clone()
    }

    pub fn set_config(&self, config: WorkspaceCollaborationConfig) {
        *write_ok(self.inner.config.write()) = config;
    }

    pub fn subscribe(&self) -> broadcast::Receiver<WorkspaceCoordinatorEvent> {
        self.inner.events.subscribe()
    }

    pub fn emit(&self, event: WorkspaceCoordinatorEvent) {
        let _ = self.inner.events.send(event);
    }

    /// Attach the file checkpoint manager used for provenance queries and
    /// change-epoch updates from committed checkpoint events.
    pub fn attach_checkpoint_manager(&self, manager: FileCheckpointManager) {
        *write_ok(self.inner.checkpoint.write()) = Some(manager.clone());
        if let Some(bus) = manager.event_bus().cloned() {
            let mut receiver = bus.subscribe();
            let weak = Arc::downgrade(&self.inner);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    loop {
                        match receiver.recv().await {
                            Ok(event) => {
                                let Some(inner) = weak.upgrade() else {
                                    return;
                                };
                                let coordinator = WorkspaceCoordinator { inner };
                                coordinator.observe_checkpoint_event(event);
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(broadcast::error::RecvError::Closed) => return,
                        }
                    }
                });
            }
        }
    }

    fn observe_checkpoint_event(&self, event: CheckpointEvent) {
        match event {
            CheckpointEvent::FileChanged { data, summary, .. } => {
                let path = data.description.clone().unwrap_or_default();
                if !self.config().enabled || path.is_empty() {
                    return;
                }
                let normalized = self.normalize_path(Path::new(&path));
                let source = summary
                    .as_ref()
                    .map(|summary| summary.source.clone())
                    .unwrap_or_else(|| data.reason.clone().unwrap_or_else(|| "external".into()));
                let timestamp = summary
                    .as_ref()
                    .map(|summary| summary.timestamp)
                    .unwrap_or_else(wf_common::now);
                let hash = summary.as_ref().map(|summary| summary.hash.clone());
                let snapshot_id = summary.as_ref().map(|summary| summary.snapshot_id.clone());
                let session_id = self.session_from_source(&source);
                let is_external = is_external_source(&source);
                let duplicate_local_tool_write = self
                    .inner
                    .last_writers
                    .get(&normalized)
                    .map(|writer| {
                        writer.tool.is_some()
                            && writer.hash.as_deref().is_some()
                            && writer.hash.as_deref() == hash.as_deref()
                            && (writer.timestamp - timestamp).abs()
                                <= CHECKPOINT_WRITE_DEDUP_WINDOW_MS
                    })
                    .unwrap_or(false);
                // Tool writes already recorded their in-memory writer and
                // change epoch; the checkpoint event only adds provenance for
                // external edits or a missing writer. Same-path same-hash
                // checkpoint echoes of a local tool write must not duplicate
                // the change record or break freshness attribution.
                let should_record = !duplicate_local_tool_write
                    && (is_external || !self.inner.last_writers.contains_key(&normalized));
                if should_record {
                    self.insert_last_writer(
                        normalized.clone(),
                        LastWriter {
                            execution_id: source.clone(),
                            session_id: session_id.clone(),
                            actor: Some(source.clone()),
                            tool: None,
                            hash,
                            timestamp,
                            snapshot_id,
                        },
                    );
                }
                if !duplicate_local_tool_write {
                    let execution_id = self.execution_from_source(&source);
                    self.record_change(
                        &normalized,
                        &source,
                        session_id,
                        execution_id,
                        timestamp,
                        true,
                    );
                }
            }
            CheckpointEvent::MergeConflicted { paths, .. } => {
                if !self.config().enabled {
                    return;
                }
                for path in paths {
                    let normalized = self.normalize_path(Path::new(&path));
                    self.record_change(&normalized, "merge", None, None, wf_common::now(), true);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn insert_last_writer(&self, path: PathBuf, writer: LastWriter) {
        self.inner.last_writers.insert(path, writer);
        if self.inner.last_writers.len() <= MAX_LAST_WRITERS {
            return;
        }
        let mut entries: Vec<(PathBuf, i64)> = self
            .inner
            .last_writers
            .iter()
            .map(|entry| (entry.key().clone(), entry.value().timestamp))
            .collect();
        entries.sort_by_key(|(_, timestamp)| *timestamp);
        let excess = entries.len().saturating_sub(MAX_LAST_WRITERS);
        for (candidate, _) in entries.into_iter().take(excess) {
            self.inner.last_writers.remove(&candidate);
        }
    }

    pub(crate) fn execution_from_source(&self, source: &str) -> Option<String> {
        let (_, hierarchy) = source.split_once(':')?;
        let root = hierarchy.split("/child:").next().unwrap_or(hierarchy);
        if self.inner.execution_owner.contains_key(root) {
            return Some(root.to_string());
        }
        if self.inner.sessions.contains_key(root) {
            return Some(root.to_string());
        }
        None
    }

    pub(crate) fn normalize_path(&self, path: &Path) -> PathBuf {
        if let Ok(canonical) = path.canonicalize() {
            return canonical;
        }
        if path.is_absolute() {
            lexical_clean(path)
        } else {
            lexical_clean(
                &std::env::current_dir()
                    .unwrap_or_else(|_| self.inner.root.clone())
                    .join(path),
            )
        }
    }

    pub(crate) fn relative_to_workspace(&self, path: &Path) -> Option<String> {
        let normalized = self.normalize_path(path);
        let rel = normalized.strip_prefix(&self.inner.root).ok()?;
        let mut parts = Vec::new();
        for component in rel.components() {
            match component {
                Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
                _ => return None,
            }
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join("/"))
        }
    }

    pub(crate) fn current_epoch(&self) -> u64 {
        self.inner.epoch.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn record_change(
        &self,
        path: &Path,
        source: &str,
        session_id: Option<String>,
        execution_id: Option<String>,
        timestamp: i64,
        bump_epoch: bool,
    ) -> u64 {
        let epoch = if bump_epoch {
            self.inner
                .epoch
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1
        } else {
            self.current_epoch()
        };
        let summary = WorkspaceChangeSummary {
            path: path.to_string_lossy().into_owned(),
            source: source.to_string(),
            timestamp,
            session_id: session_id.clone(),
            execution_id: execution_id.clone(),
        };
        {
            let mut changes = lock_ok(self.inner.changes.lock());
            changes.push_back((epoch, summary.clone()));
            while changes.len() > MAX_RECENT_CHANGES {
                changes.pop_front();
            }
        }
        self.emit(WorkspaceCoordinatorEvent::ChangeRecorded {
            workspace_root: self.inner.root.to_string_lossy().into_owned(),
            epoch,
            change: summary,
        });
        epoch
    }

    pub fn recent_changes_since(&self, epoch: u64) -> Vec<WorkspaceChangeSummary> {
        let changes = lock_ok(self.inner.changes.lock());
        changes
            .iter()
            .filter(|(change_epoch, _)| *change_epoch > epoch)
            .map(|(_, change)| change.clone())
            .collect()
    }

    pub fn recent_conflicts(&self, limit: usize) -> Vec<FileConflictRecord> {
        let conflicts = lock_ok(self.inner.conflicts.lock());
        conflicts
            .iter()
            .rev()
            .take(limit)
            .cloned()
            .collect::<Vec<_>>()
    }

    pub(crate) fn push_conflict(&self, record: FileConflictRecord) {
        let mut conflicts = lock_ok(self.inner.conflicts.lock());
        conflicts.push_back(record);
        while conflicts.len() > MAX_RECENT_CONFLICTS {
            conflicts.pop_front();
        }
    }
}

/// Normalize a workspace root to an absolute canonical path when possible.
pub fn normalize_workspace_root(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    lexical_clean(&absolute)
}

fn lexical_clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Coordination state directory for a normalized workspace root. State lives
/// in the per-user data directory so coordination files never appear inside
/// the workspace tree or enter git status, search, checkpoints or watchers.
pub fn coordination_dir_for_workspace(root: &Path) -> PathBuf {
    resolve_coordination_dir(&normalize_workspace_root(root))
}

fn resolve_coordination_dir(root: &Path) -> PathBuf {
    let digest = crate::sha256_hex(root.to_string_lossy().as_bytes());
    let dir = checkpoint_file::store_path::default_data_dir()
        .join("wf")
        .join("coordination")
        .join(&digest[..16]);
    let _ = ensure_private_dir(&dir);
    dir
}

pub(crate) fn ensure_private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn mtime_ms(meta: &std::fs::Metadata) -> Option<i64> {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as i64)
}

fn is_external_source(source: &str) -> bool {
    if matches!(source, "human" | "manual" | "merge" | "review") {
        return true;
    }
    !source.starts_with("agent:") && !source.starts_with("wf:") && !source.starts_with("sub:")
}

/// Command display label for lock metadata and events. Only the executable
/// basename is kept so arguments, headers and environment assignments never
/// reach coordination files or client-visible events.
pub(crate) fn command_summary(command: &str) -> String {
    let first = command.split_whitespace().next().unwrap_or_default();
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
    let clipped: String = base.chars().take(64).collect();
    if clipped.is_empty() {
        "command".to_string()
    } else {
        clipped
    }
}

/// Poll interval for wait loops.
pub(crate) const WAIT_POLL: Duration = Duration::from_millis(10);

pub(crate) fn atomic_write_private(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", wf_common::generate_id()));
    std::fs::write(&tmp, contents)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}
