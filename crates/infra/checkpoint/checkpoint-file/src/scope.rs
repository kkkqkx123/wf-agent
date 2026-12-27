//! Scope/session sampling logic for per-execution before/after snapshots.
//!
//! Originally the observer trait impl did two jobs: translate
//! `PreciseFileChange` → `PreciseFileEvent` for `apply_precise_file_events`,
//! and manage per-execution `HashMap<PathBuf, String>` before/after snapshots
//! for foreground scoped runs and background sessions. The second job is the
//! scope of this module: both foreground `execute_command` and background
//! `execute_in_session` need the same workspace-intersection resolution,
//! before-snapshot capture and after-snapshot diffing.
//!
//! `ScopeCapture` bundles those helpers behind a single struct so
//! `CheckpointSession` (and any future non-session caller) can drive scope
//! sampling without reaching into `script_capture` or `scan` individually.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;

use crate::FileCheckpointManager;
use crate::WorkspaceChangeCollector;
use crate::WorkspaceScanner;
use checkpoint_base::ActorId;

/// Lease held across one shell sampling window (before-capture, command
/// execution, after-diff-commit). Write leases track an overlapping write
/// scope in the shared registry; overlapping write scopes never coexist,
/// so their before/after scans cannot interleave and misattribute writes.
/// Non-overlapping write scopes run in parallel. Unknown-effect commands
/// hold the registry-wide unknown lease instead, which excludes every
/// scoped write and every other unknown lease. Read commands never take
/// a lease and never sample.
pub struct ShellWindowGuard {
    registry: Arc<SessionScopeRegistry>,
    id: u64,
    unknown: bool,
}

impl std::fmt::Debug for ShellWindowGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShellWindowGuard")
            .field("id", &self.id)
            .finish()
    }
}

impl Drop for ShellWindowGuard {
    fn drop(&mut self) {
        if self.unknown {
            self.registry.release_unknown(self.id);
        } else {
            self.registry.release_scoped_write(self.id);
        }
    }
}

/// Outcome of acquiring a scoped shell-window lease. `Disabled` means no
/// sampling domain (serialization off, read command, or missing scope);
/// `TimedOut` means an overlapping write forced a degraded path where the
/// caller must skip sampling instead of submitting a misattributed diff.
pub enum ShellWindowOutcome {
    Acquired(ShellWindowGuard),
    Disabled,
    TimedOut,
}

/// Resolve the shell scope intersection: the requested directory intersected
/// with the workspace root. Returns `None` for out-of-workspace execution
/// (explicit "no synchronous capture range", never a whole-workspace scan).
/// When the requested scope encloses the workspace, the scope is narrowed to
/// the workspace root.
///
/// Containment is re-checked on the physical path: a lexically-inside scope
/// that physically escapes through a symlink is rejected. The returned path
/// stays lexical so capture keys remain stable; the physical check only
/// gates admission. Not-yet-existing scopes keep the lexical result and are
/// re-checked at capture time by the collector.
pub fn resolve_shell_scope(workspace_root: &Path, scope_dir: &Path) -> Option<PathBuf> {
    let ws = crate::watcher::normalize_absolute_path(workspace_root);
    let scope = crate::watcher::normalize_absolute_path(scope_dir);
    let resolved = if scope.starts_with(&ws) {
        scope
    } else if ws.starts_with(&scope) {
        ws
    } else {
        return None;
    };
    if let Ok(physical) = resolved.canonicalize() {
        let ws_physical = workspace_root
            .canonicalize()
            .unwrap_or_else(|_| crate::watcher::normalize_absolute_path(workspace_root));
        if !physical.starts_with(&ws_physical) {
            tracing::warn!(
                scope = %resolved.display(),
                "shell scope escapes workspace through symlink; rejecting"
            );
            return None;
        }
    }
    Some(resolved)
}

/// Manager-owned registry for scoped shell sampling state.
///
/// Previously each `ScopeCapture` carried its own maps, so background
/// session state died with the handle that created it and concurrent
/// sessions from cloned managers diverged. The registry is now owned by
/// `FileCheckpointManager` (shared `Arc`) and every `ScopeCapture` borrows
/// it, so any session handle routes to the same per-execution state.
/// Entries are keyed by `execution_id|scope` / `session_id` and removed on
/// scope/session end; handles dropped mid-scope leak one entry until the
/// matching end call.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveWriteScope {
    id: u64,
    scope: PathBuf,
    execution: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveUnknownScope {
    id: u64,
    execution: String,
}

fn scopes_overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

#[derive(Debug)]
pub struct SessionScopeRegistry {
    /// `execution_id|scope` -> before hashes for foreground scoped runs.
    scoped_before: DashMap<String, HashMap<PathBuf, String>>,
    /// `session_id|scope` -> before hashes for background sessions. A
    /// session restarted under a different scope gets its own entry instead
    /// of silently reusing the old domain.
    session_before: DashMap<String, HashMap<PathBuf, String>>,
    /// `session_id|scope` -> resolved scope dir.
    session_scope: DashMap<String, PathBuf>,
    /// Active overlapping write scopes. Read commands never enter this set.
    /// Non-overlapping writes run in parallel; overlapping writes serialize.
    /// Guarded by a short critical section, never held across command
    /// execution. Per-manager: one manager per workspace per process is
    /// required; clone the manager to share the domain.
    active_writes: parking_lot::Mutex<Vec<ActiveWriteScope>>,
    /// At most one active unknown-effect window. While present, no scoped
    /// write may start, and no second unknown window may start. The slot
    /// is empty most of the time; `Vec` stays linear because overlap
    /// checks must compare every live scope anyway and the live set is tiny.
    active_unknown: parking_lot::Mutex<Option<ActiveUnknownScope>>,
    next_window_id: AtomicU64,
    /// Master switch for scoped write leases (from
    /// `FileCheckpointConfig::scope_serialization`).
    serialization_enabled: AtomicBool,
    /// Wait budget for an overlapping write lease in milliseconds.
    serialization_timeout_ms: AtomicU64,
}

impl Default for SessionScopeRegistry {
    fn default() -> Self {
        Self {
            scoped_before: DashMap::new(),
            session_before: DashMap::new(),
            session_scope: DashMap::new(),
            active_writes: parking_lot::Mutex::new(Vec::new()),
            active_unknown: parking_lot::Mutex::new(None),
            next_window_id: AtomicU64::new(1),
            serialization_enabled: AtomicBool::new(true),
            serialization_timeout_ms: AtomicU64::new(
                wf_types::config::file_checkpoint::ScopeSerializationConfig::DEFAULT_LOCK_TIMEOUT_MS,
            ),
        }
    }
}

impl SessionScopeRegistry {
    /// Apply the configured serialization policy. Missing sections keep
    /// the default (enabled with the built-in wait budget). Intended to run
    /// once at manager construction; later writes are sequentially
    /// consistent but race with in-flight waiters.
    pub fn set_scope_serialization(
        &self,
        config: Option<&wf_types::config::file_checkpoint::ScopeSerializationConfig>,
    ) {
        let (enabled, timeout_ms) =
            wf_types::config::file_checkpoint::ScopeSerializationConfig::resolve(config);
        self.serialization_enabled.store(enabled, Ordering::SeqCst);
        self.serialization_timeout_ms
            .store(timeout_ms, Ordering::SeqCst);
    }

    fn serialization_timeout(&self) -> Duration {
        Duration::from_millis(self.serialization_timeout_ms.load(Ordering::SeqCst))
    }

    fn try_insert_write(
        self: &Arc<Self>,
        scope: &Path,
        execution: &str,
    ) -> Option<ShellWindowGuard> {
        let unknown = self.active_unknown.lock();
        if unknown.is_some() {
            return None;
        }
        let mut active = self.active_writes.lock();
        if active
            .iter()
            .any(|entry| scopes_overlap(&entry.scope, scope))
        {
            return None;
        }
        let id = self.next_window_id.fetch_add(1, Ordering::SeqCst);
        active.push(ActiveWriteScope {
            id,
            scope: scope.to_path_buf(),
            execution: execution.to_string(),
        });
        drop(unknown);
        Some(ShellWindowGuard {
            registry: Arc::clone(self),
            id,
            unknown: false,
        })
    }

    fn try_insert_unknown(self: &Arc<Self>, execution: &str) -> Option<ShellWindowGuard> {
        let mut unknown = self.active_unknown.lock();
        if unknown.is_some() {
            return None;
        }
        let active = self.active_writes.lock();
        if !active.is_empty() {
            return None;
        }
        let id = self.next_window_id.fetch_add(1, Ordering::SeqCst);
        *unknown = Some(ActiveUnknownScope {
            id,
            execution: execution.to_string(),
        });
        Some(ShellWindowGuard {
            registry: Arc::clone(self),
            id,
            unknown: true,
        })
    }

    fn release_scoped_write(&self, id: u64) {
        let mut active = self.active_writes.lock();
        if let Some(pos) = active.iter().position(|entry| entry.id == id) {
            active.remove(pos);
        }
    }

    fn release_unknown(&self, id: u64) {
        let mut unknown = self.active_unknown.lock();
        if unknown.as_ref().is_some_and(|entry| entry.id == id) {
            *unknown = None;
        }
    }

    fn scoped_write_timed_out(&self, entity: &str, execution: &str, scope: &Path) {
        tracing::warn!(
            entity = %entity,
            execution = %execution,
            scope = %scope.display(),
            effect = "write",
            timeout_ms = self.serialization_timeout().as_millis() as u64,
            "shell scoped write wait expired; sampling skipped, command still runs"
        );
    }

    fn unknown_wait_timed_out(&self, entity: &str, execution: &str) {
        tracing::warn!(
            entity = %entity,
            execution = %execution,
            effect = "unknown",
            timeout_ms = self.serialization_timeout().as_millis() as u64,
            "shell unknown wait expired; sampling skipped, command still runs"
        );
    }

    pub async fn acquire_scoped_write(
        self: &Arc<Self>,
        entity: &str,
        execution: &str,
        scope: &Path,
    ) -> ShellWindowOutcome {
        if !self.serialization_enabled.load(Ordering::SeqCst) {
            return ShellWindowOutcome::Disabled;
        }
        let timeout = self.serialization_timeout();
        let deadline = Instant::now() + timeout;
        let mut backoff = Duration::from_millis(1);
        loop {
            if let Some(guard) = self.try_insert_write(scope, execution) {
                return ShellWindowOutcome::Acquired(guard);
            }
            if Instant::now() >= deadline {
                self.scoped_write_timed_out(entity, execution, scope);
                return ShellWindowOutcome::TimedOut;
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_millis(50));
        }
    }

    pub fn blocking_acquire_scoped_write(
        self: &Arc<Self>,
        entity: &str,
        execution: &str,
        scope: &Path,
    ) -> ShellWindowOutcome {
        if !self.serialization_enabled.load(Ordering::SeqCst) {
            return ShellWindowOutcome::Disabled;
        }
        let timeout = self.serialization_timeout();
        let deadline = Instant::now() + timeout;
        let mut backoff = Duration::from_millis(1);
        loop {
            if let Some(guard) = self.try_insert_write(scope, execution) {
                return ShellWindowOutcome::Acquired(guard);
            }
            if Instant::now() >= deadline {
                self.scoped_write_timed_out(entity, execution, scope);
                return ShellWindowOutcome::TimedOut;
            }
            std::thread::sleep(backoff);
            backoff = (backoff * 2).min(Duration::from_millis(50));
        }
    }

    pub fn try_acquire_scoped_write(self: &Arc<Self>, scope: &Path) -> ShellWindowOutcome {
        if !self.serialization_enabled.load(Ordering::SeqCst) {
            return ShellWindowOutcome::Disabled;
        }
        match self.try_insert_write(scope, "monitor") {
            Some(guard) => ShellWindowOutcome::Acquired(guard),
            None => ShellWindowOutcome::TimedOut,
        }
    }

    pub async fn acquire_unknown(
        self: &Arc<Self>,
        entity: &str,
        execution: &str,
    ) -> ShellWindowOutcome {
        if !self.serialization_enabled.load(Ordering::SeqCst) {
            return ShellWindowOutcome::Disabled;
        }
        let timeout = self.serialization_timeout();
        let deadline = Instant::now() + timeout;
        let mut backoff = Duration::from_millis(1);
        loop {
            if let Some(guard) = self.try_insert_unknown(execution) {
                return ShellWindowOutcome::Acquired(guard);
            }
            if Instant::now() >= deadline {
                self.unknown_wait_timed_out(entity, execution);
                return ShellWindowOutcome::TimedOut;
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_millis(50));
        }
    }

    pub fn blocking_acquire_unknown(
        self: &Arc<Self>,
        entity: &str,
        execution: &str,
    ) -> ShellWindowOutcome {
        if !self.serialization_enabled.load(Ordering::SeqCst) {
            return ShellWindowOutcome::Disabled;
        }
        let timeout = self.serialization_timeout();
        let deadline = Instant::now() + timeout;
        let mut backoff = Duration::from_millis(1);
        loop {
            if let Some(guard) = self.try_insert_unknown(execution) {
                return ShellWindowOutcome::Acquired(guard);
            }
            if Instant::now() >= deadline {
                self.unknown_wait_timed_out(entity, execution);
                return ShellWindowOutcome::TimedOut;
            }
            std::thread::sleep(backoff);
            backoff = (backoff * 2).min(Duration::from_millis(50));
        }
    }

    pub fn try_acquire_unknown(self: &Arc<Self>) -> ShellWindowOutcome {
        if !self.serialization_enabled.load(Ordering::SeqCst) {
            return ShellWindowOutcome::Disabled;
        }
        match self.try_insert_unknown("monitor") {
            Some(guard) => ShellWindowOutcome::Acquired(guard),
            None => ShellWindowOutcome::TimedOut,
        }
    }
}

/// Outcome of ending a scope: distinguishes applied changes from no-change
/// and failures so callers never confuse an empty diff with a failed commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeEndOutcome {
    Applied { applied: usize },
    NoChange,
    Skipped,
    Failed { reason: String },
}

/// Per-execution view over the shared sampling registry.
#[derive(Clone)]
pub struct ScopeCapture {
    manager: FileCheckpointManager,
    actor: ActorId,
    entity_id: String,
    scopes: Arc<SessionScopeRegistry>,
    scope: Option<wf_types::config::file_scope::ResolvedFileScope>,
}

impl ScopeCapture {
    pub fn new(
        manager: FileCheckpointManager,
        actor: ActorId,
        entity_id: &str,
    ) -> Result<Self, checkpoint_base::error::CheckpointError> {
        Self::new_with_scope(manager, actor, entity_id, None)
    }

    pub fn new_with_scope(
        manager: FileCheckpointManager,
        actor: ActorId,
        entity_id: &str,
        scope: Option<wf_types::config::file_scope::ResolvedFileScope>,
    ) -> Result<Self, checkpoint_base::error::CheckpointError> {
        let scopes = manager.session_scopes();
        Ok(Self::with_shared_and_scope(
            manager, actor, entity_id, scopes, scope,
        ))
    }

    pub fn with_shared(
        manager: FileCheckpointManager,
        actor: ActorId,
        entity_id: &str,
        scopes: Arc<SessionScopeRegistry>,
    ) -> Self {
        Self {
            manager,
            actor,
            entity_id: entity_id.to_string(),
            scopes,
            scope: None,
        }
    }

    pub fn with_shared_and_scope(
        manager: FileCheckpointManager,
        actor: ActorId,
        entity_id: &str,
        scopes: Arc<SessionScopeRegistry>,
        scope: Option<wf_types::config::file_scope::ResolvedFileScope>,
    ) -> Self {
        Self {
            manager,
            actor,
            entity_id: entity_id.to_string(),
            scopes,
            scope,
        }
    }

    fn intersected_capture_scopes(&self, resolved: &Path) -> Option<Vec<String>> {
        let Some(scope) = self.scope.as_ref() else {
            return Some(vec![resolved.to_string_lossy().to_string()]);
        };
        if !scope.enabled || scope.checkpoint_prefixes.is_empty() {
            return None;
        }
        use wf_types::config::file_scope::scope_path_contains;
        let resolved_str = resolved.to_string_lossy().to_string();
        let mut out: Vec<String> = Vec::new();
        for prefix in &scope.checkpoint_prefixes {
            if scope_path_contains(&resolved_str, prefix) {
                out.push(prefix.clone());
            } else if scope_path_contains(prefix, &resolved_str) {
                out.push(resolved_str.clone());
                break;
            }
        }
        out.sort();
        out.dedup();
        if out.is_empty() {
            None
        } else {
            Some(out)
        }
    }

    // ---- serialization (scoped write sampling windows) ----
    //
    // Write and unknown commands hold the returned lease across sampling
    // boundaries (session baselines, command windows, final diffs). Read
    // commands never acquire a lease and never sample. The monitor-thread
    // safety net uses the non-blocking probe and skips on contention.
    // `TimedOut` always means skip sampling.

    pub async fn acquire_scoped_write(
        &self,
        execution_id: &str,
        scope_dir: &Path,
    ) -> ShellWindowOutcome {
        self.scopes
            .acquire_scoped_write(&self.entity_id, execution_id, scope_dir)
            .await
    }

    pub fn blocking_acquire_scoped_write(
        &self,
        execution_id: &str,
        scope_dir: &Path,
    ) -> ShellWindowOutcome {
        self.scopes
            .blocking_acquire_scoped_write(&self.entity_id, execution_id, scope_dir)
    }

    pub fn try_acquire_scoped_write(&self, scope_dir: &Path) -> ShellWindowOutcome {
        self.scopes.try_acquire_scoped_write(scope_dir)
    }

    pub async fn acquire_unknown(&self, execution_id: &str) -> ShellWindowOutcome {
        self.scopes
            .acquire_unknown(&self.entity_id, execution_id)
            .await
    }

    pub fn blocking_acquire_unknown(&self, execution_id: &str) -> ShellWindowOutcome {
        self.scopes
            .blocking_acquire_unknown(&self.entity_id, execution_id)
    }

    // ---- foreground scope helpers ----

    pub fn begin_scope(&self, execution_id: &str, scope_dir: &Path) -> Option<PathBuf> {
        let Some(root) = self.manager.workspace_root() else {
            tracing::warn!(
                entity = %self.entity_id,
                execution = %execution_id,
                scope = %scope_dir.display(),
                "scope capture skipped: no workspace root"
            );
            return None;
        };
        let Some(scope) = resolve_shell_scope(root, scope_dir) else {
            tracing::warn!(
                entity = %self.entity_id,
                execution = %execution_id,
                scope = %scope_dir.display(),
                "scope capture skipped: outside workspace root"
            );
            return None;
        };
        let Some(capture_scopes) = self.intersected_capture_scopes(&scope) else {
            tracing::warn!(
                entity = %self.entity_id,
                execution = %execution_id,
                scope = %scope.display(),
                "scope capture skipped: outside checkpoint prefixes"
            );
            return None;
        };
        // A failed before-capture disables the scope: recording an empty
        // baseline would misreport the whole scope as newly added content.
        let before = self.capture_scopes(&capture_scopes, &scope)?;
        self.scopes
            .scoped_before
            .insert(key(execution_id, &scope), before);
        Some(scope)
    }

    pub fn end_scope(
        &self,
        execution_id: &str,
        scope_dir: &Path,
        terminated: bool,
    ) -> ScopeEndOutcome {
        let Some(root) = self.manager.workspace_root() else {
            tracing::warn!(
                entity = %self.entity_id,
                execution = %execution_id,
                scope = %scope_dir.display(),
                "scope end skipped: no workspace root"
            );
            return ScopeEndOutcome::Skipped;
        };
        let Some(scope) = resolve_shell_scope(root, scope_dir) else {
            tracing::warn!(
                entity = %self.entity_id,
                execution = %execution_id,
                scope = %scope_dir.display(),
                "scope end skipped: outside workspace root"
            );
            return ScopeEndOutcome::Skipped;
        };
        let Some(capture_scopes) = self.intersected_capture_scopes(&scope) else {
            tracing::warn!(
                entity = %self.entity_id,
                execution = %execution_id,
                scope = %scope.display(),
                "scope end skipped: outside checkpoint prefixes"
            );
            return ScopeEndOutcome::Skipped;
        };
        if !terminated {
            return ScopeEndOutcome::Skipped;
        }
        let scoped_key = key(execution_id, &scope);
        let Some(before) = self
            .scopes
            .scoped_before
            .remove(&scoped_key)
            .map(|(_, v)| v)
        else {
            return ScopeEndOutcome::Skipped;
        };
        match self.apply_scoped_diff_list(&scope, &capture_scopes, &before, execution_id) {
            Ok(0) => ScopeEndOutcome::NoChange,
            Ok(applied) => ScopeEndOutcome::Applied { applied },
            Err(e) => ScopeEndOutcome::Failed {
                reason: e.to_string(),
            },
        }
    }

    // ---- background session helpers ----

    /// Begin a background session domain. The entry is keyed by session id
    /// plus resolved scope: restarting the same session under a different
    /// scope opens a new domain (with a warning) instead of silently
    /// reusing the old one. A failed capture disables the domain: no empty
    /// baseline is recorded.
    pub fn begin_session(&self, session_id: &str, scope_dir: &Path) -> Option<PathBuf> {
        let Some(root) = self.manager.workspace_root() else {
            tracing::warn!(
                entity = %self.entity_id,
                session = %session_id,
                scope = %scope_dir.display(),
                "session capture skipped: no workspace root"
            );
            return None;
        };
        let Some(scope) = resolve_shell_scope(root, scope_dir) else {
            tracing::warn!(
                entity = %self.entity_id,
                session = %session_id,
                scope = %scope_dir.display(),
                "session capture skipped: outside workspace root"
            );
            return None;
        };
        let Some(capture_scopes) = self.intersected_capture_scopes(&scope) else {
            tracing::warn!(
                entity = %self.entity_id,
                session = %session_id,
                scope = %scope.display(),
                "session capture skipped: outside checkpoint prefixes"
            );
            return None;
        };
        let session_key = key(session_id, &scope);
        if let Some(before) = self.capture_scopes(&capture_scopes, &scope) {
            if self.scopes.session_before.contains_key(&session_key) {
                return Some(scope);
            }
            if self.scopes.session_scope.iter().any(|e| {
                e.key()
                    .strip_prefix(session_id)
                    .is_some_and(|rest| rest.starts_with('|'))
            }) {
                tracing::warn!(
                    session = %session_id,
                    scope = %scope.display(),
                    "session restarted under a different scope; opening a new domain"
                );
            }
            self.scopes
                .session_before
                .insert(session_key.clone(), before);
            self.scopes.session_scope.insert(session_key, scope.clone());
        }
        Some(scope)
    }

    /// Flush every domain of a session: each `session_id|scope` entry diffs
    /// and refreshes its own baseline.
    pub fn session_command_finished(&self, session_id: &str, execution_id: &str) {
        let prefix = format!("{session_id}|");
        let domains: Vec<(String, PathBuf, HashMap<PathBuf, String>)> = self
            .scopes
            .session_scope
            .iter()
            .filter(|e| e.key().starts_with(&prefix))
            .filter_map(|e| {
                let session_key = e.key().clone();
                let scope = e.value().clone();
                self.scopes
                    .session_before
                    .get(&session_key)
                    .map(|b| (session_key, scope, b.clone()))
            })
            .collect();
        for (session_key, scope, before) in domains {
            let Some(capture_scopes) = self.intersected_capture_scopes(&scope) else {
                continue;
            };
            let _ = self.apply_scoped_diff_list(&scope, &capture_scopes, &before, execution_id);
            if let Some(next) = self.capture_scopes(&capture_scopes, &scope) {
                self.scopes.session_before.insert(session_key, next);
            }
        }
    }

    /// End a session: flush and drop every domain registered under the
    /// session id, so no entry leaks when the scope changed mid-session.
    pub fn end_session(&self, session_id: &str, execution_id: &str) {
        let prefix = format!("{session_id}|");
        let keys: Vec<String> = self
            .scopes
            .session_scope
            .iter()
            .filter(|e| e.key().starts_with(&prefix))
            .map(|e| e.key().clone())
            .collect();
        for session_key in keys {
            let before = self
                .scopes
                .session_before
                .remove(&session_key)
                .map(|(_, v)| v);
            let scope = self
                .scopes
                .session_scope
                .remove(&session_key)
                .map(|(_, v)| v);
            if let (Some(before), Some(scope)) = (before, scope) {
                if let Some(capture_scopes) = self.intersected_capture_scopes(&scope) {
                    let _ =
                        self.apply_scoped_diff_list(&scope, &capture_scopes, &before, execution_id);
                }
            }
        }
    }

    // ---- async offload wrappers ----
    // Filesystem scans and SQLite writes block the async runtime. Async
    // tool handlers must use these variants so blocking work runs on the
    // blocking pool instead of stalling the reactor.

    pub async fn begin_scope_async(
        &self,
        execution_id: String,
        scope_dir: PathBuf,
    ) -> Option<PathBuf> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.begin_scope(&execution_id, &scope_dir))
            .await
            .ok()
            .flatten()
    }

    pub async fn end_scope_async(
        &self,
        execution_id: String,
        scope_dir: PathBuf,
        terminated: bool,
    ) -> ScopeEndOutcome {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.end_scope(&execution_id, &scope_dir, terminated))
            .await
            .unwrap_or(ScopeEndOutcome::Failed {
                reason: "scope end task failed".to_string(),
            })
    }

    // ---- internals ----

    fn collector_for_list(&self, scopes: &[String]) -> Option<WorkspaceChangeCollector> {
        let root = self.manager.workspace_root()?;
        let scanner = WorkspaceScanner::new(self.manager.scan_config().clone())
            .with_user_repo_root(crate::git_store::external::discover_repo_root(root));
        let collector = WorkspaceChangeCollector::new(root, scopes, scanner);
        if collector.has_scope() {
            Some(collector)
        } else {
            None
        }
    }

    fn capture_scopes(
        &self,
        scopes: &[String],
        display_path: &Path,
    ) -> Option<HashMap<PathBuf, String>> {
        let collector = self.collector_for_list(scopes)?;
        match collector.capture() {
            Ok(map) => Some(map),
            Err(err) => {
                tracing::warn!(
                    entity = %self.entity_id,
                    scope = %display_path.display(),
                    error = %err,
                    "scoped capture (before/after) failed; sampling marked incomplete"
                );
                None
            }
        }
    }

    fn apply_scoped_diff_list(
        &self,
        display_path: &Path,
        capture_scopes: &[String],
        before: &HashMap<PathBuf, String>,
        execution_id: &str,
    ) -> Result<usize, checkpoint_base::error::CheckpointError> {
        let Some(root) = self.manager.workspace_root() else {
            return Err(checkpoint_base::error::CheckpointError::Validation {
                reason: "no workspace root for scoped diff".to_string(),
            });
        };
        let collector = match self.collector_for_list(capture_scopes) {
            Some(c) => c,
            None => {
                return Err(checkpoint_base::error::CheckpointError::Validation {
                    reason: "no scope collector".to_string(),
                });
            }
        };
        let after = match collector.capture() {
            Ok(map) => map,
            Err(err) => {
                tracing::warn!(
                    entity = %self.entity_id,
                    execution = %execution_id,
                    scope = %display_path.display(),
                    stage = "after",
                    error = %err,
                    "scoped after-capture failed"
                );
                return Err(checkpoint_base::error::CheckpointError::Internal(format!(
                    "scoped after-capture failed: {err}"
                )));
            }
        };
        let changes = WorkspaceChangeCollector::diff(before, &after);
        if changes.is_empty() {
            return Ok(0);
        }
        match self.manager.apply_workspace_changes(
            &self.actor,
            root,
            &changes,
            self.manager.failure_behavior(),
        ) {
            Ok(applied) => {
                tracing::debug!(
                    entity = %self.entity_id,
                    execution = %execution_id,
                    scope = %display_path.display(),
                    applied,
                    total = changes.len(),
                    "scoped shell diff applied into agent partition"
                );
                Ok(applied)
            }
            Err(err) => {
                tracing::warn!(
                    entity = %self.entity_id,
                    execution = %execution_id,
                    scope = %display_path.display(),
                    error = %err,
                    "scoped shell diff apply failed"
                );
                Err(err)
            }
        }
    }
}

fn key(execution_id: &str, scope: &Path) -> String {
    format!("{}|{}", execution_id, scope.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_scope_intersection_rules() {
        let ws = Path::new("/ws");
        assert_eq!(
            resolve_shell_scope(ws, Path::new("/ws/sub")),
            Some(PathBuf::from("/ws/sub"))
        );
        assert_eq!(
            resolve_shell_scope(ws, Path::new("/")),
            Some(PathBuf::from("/ws"))
        );
        assert_eq!(resolve_shell_scope(ws, Path::new("/tmp")), None);
    }

    #[test]
    fn symlinked_scope_escaping_workspace_is_rejected() {
        let ws = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), ws.path().join("evil")).unwrap();
        assert_eq!(
            resolve_shell_scope(ws.path(), &ws.path().join("evil")),
            None
        );
    }

    #[test]
    fn begin_session_same_id_new_scope_opens_new_domain() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager = FileCheckpointManager::new_in_memory().unwrap();
        manager.set_workspace_root(Some(dir.path().to_path_buf()));
        std::fs::create_dir_all(dir.path().join("a")).unwrap();
        std::fs::create_dir_all(dir.path().join("b")).unwrap();
        let actor = manager.actor_id_for("e1");
        let capture = ScopeCapture::new(manager.clone(), actor, "e1").unwrap();
        assert!(capture.begin_session("s1", &dir.path().join("a")).is_some());
        assert!(capture.begin_session("s1", &dir.path().join("b")).is_some());
        let scopes = manager.session_scopes();
        assert_eq!(scopes.session_scope.len(), 2);
        capture.end_session("s1", "exec-1");
        assert!(scopes.session_scope.is_empty());
        assert!(scopes.session_before.is_empty());
    }

    fn disabled_config() -> Option<wf_types::config::file_checkpoint::ScopeSerializationConfig> {
        Some(
            wf_types::config::file_checkpoint::ScopeSerializationConfig {
                enabled: false,
                lock_timeout_ms: None,
            },
        )
    }

    fn short_timeout_config() -> Option<wf_types::config::file_checkpoint::ScopeSerializationConfig>
    {
        Some(
            wf_types::config::file_checkpoint::ScopeSerializationConfig {
                enabled: true,
                lock_timeout_ms: Some(5),
            },
        )
    }

    #[test]
    fn disabled_serialization_reports_disabled_without_waiting() {
        let registry = std::sync::Arc::new(SessionScopeRegistry::default());
        registry.set_scope_serialization(disabled_config().as_ref());
        let scope = std::path::Path::new("/ws");
        assert!(matches!(
            registry.try_acquire_scoped_write(scope),
            ShellWindowOutcome::Disabled
        ));
        assert!(matches!(
            registry.blocking_acquire_scoped_write("e", "x", scope),
            ShellWindowOutcome::Disabled
        ));
        assert!(matches!(
            registry.try_acquire_unknown(),
            ShellWindowOutcome::Disabled
        ));
        assert!(matches!(
            registry.blocking_acquire_unknown("e", "x"),
            ShellWindowOutcome::Disabled
        ));
    }

    #[test]
    fn overlapping_writes_contend_disjoint_writes_parallelize() {
        let registry = std::sync::Arc::new(SessionScopeRegistry::default());
        registry.set_scope_serialization(short_timeout_config().as_ref());
        let scope_a = std::path::PathBuf::from("/ws/a");
        let scope_b = std::path::PathBuf::from("/ws/b");
        let _held = match registry.try_acquire_scoped_write(&scope_a) {
            ShellWindowOutcome::Acquired(guard) => guard,
            ShellWindowOutcome::Disabled | ShellWindowOutcome::TimedOut => {
                panic!("fresh registry must grant the permit")
            }
        };
        assert!(matches!(
            registry.try_acquire_scoped_write(&scope_a),
            ShellWindowOutcome::TimedOut
        ));
        assert!(matches!(
            registry.try_acquire_scoped_write(&scope_b),
            ShellWindowOutcome::Acquired(_)
        ));
        assert!(matches!(
            registry.blocking_acquire_scoped_write("e", "x", &scope_a),
            ShellWindowOutcome::TimedOut
        ));
    }

    #[tokio::test]
    async fn contended_async_acquire_reports_timeout() {
        let registry = std::sync::Arc::new(SessionScopeRegistry::default());
        registry.set_scope_serialization(short_timeout_config().as_ref());
        let scope = std::path::PathBuf::from("/ws/a");
        let _held = match registry.try_acquire_scoped_write(&scope) {
            ShellWindowOutcome::Acquired(guard) => guard,
            ShellWindowOutcome::Disabled | ShellWindowOutcome::TimedOut => {
                panic!("fresh registry must grant the permit")
            }
        };
        assert!(matches!(
            registry.acquire_scoped_write("e", "x", &scope).await,
            ShellWindowOutcome::TimedOut
        ));
    }

    #[test]
    fn unknown_window_excludes_every_write_scope() {
        let registry = std::sync::Arc::new(SessionScopeRegistry::default());
        registry.set_scope_serialization(short_timeout_config().as_ref());
        let disjoint = std::path::PathBuf::from("/ws/other");
        let _unknown = match registry.try_acquire_unknown() {
            ShellWindowOutcome::Acquired(guard) => guard,
            ShellWindowOutcome::Disabled | ShellWindowOutcome::TimedOut => {
                panic!("fresh registry must grant the unknown permit")
            }
        };
        assert!(matches!(
            registry.try_acquire_unknown(),
            ShellWindowOutcome::TimedOut
        ));
        assert!(matches!(
            registry.try_acquire_scoped_write(&disjoint),
            ShellWindowOutcome::TimedOut
        ));
    }

    #[test]
    fn write_window_blocks_unknown() {
        let registry = std::sync::Arc::new(SessionScopeRegistry::default());
        registry.set_scope_serialization(short_timeout_config().as_ref());
        let scope = std::path::PathBuf::from("/ws/a");
        let _held = match registry.try_acquire_scoped_write(&scope) {
            ShellWindowOutcome::Acquired(guard) => guard,
            ShellWindowOutcome::Disabled | ShellWindowOutcome::TimedOut => {
                panic!("fresh registry must grant the permit")
            }
        };
        assert!(matches!(
            registry.try_acquire_unknown(),
            ShellWindowOutcome::TimedOut
        ));
    }

    #[test]
    fn unknown_release_unblocks_writes() {
        let registry = std::sync::Arc::new(SessionScopeRegistry::default());
        registry.set_scope_serialization(short_timeout_config().as_ref());
        let scope = std::path::PathBuf::from("/ws/a");
        {
            let _unknown = match registry.try_acquire_unknown() {
                ShellWindowOutcome::Acquired(guard) => guard,
                ShellWindowOutcome::Disabled | ShellWindowOutcome::TimedOut => {
                    panic!("fresh registry must grant the unknown permit")
                }
            };
        }
        assert!(matches!(
            registry.try_acquire_scoped_write(&scope),
            ShellWindowOutcome::Acquired(_)
        ));
    }
}
