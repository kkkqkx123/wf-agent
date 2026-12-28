mod capture;
mod lifecycle;
mod queries;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_b;
mod types;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use dashmap::DashMap;

use crate::event::CheckpointEventBus;
use crate::manager_store::{ManagerPolicy, ManagerStore};
use checkpoint_base::actor::cache::ActorCache;
use checkpoint_base::clock::CheckpointClock;

pub use wf_types::config::file_checkpoint::ApprovalPolicy;

/// Called after one context archive commit with the new archive digest.
/// Advancing the revision table is asynchronous at the caller, so the hook
/// reports commit fact only; reconciliation repairs a failed advance.
pub type RevisionAdvanceHook = Arc<dyn Fn(&str, String) + Send + Sync>;

pub use types::{
    FileCheckpoint, FileCheckpointMetadata, FileCheckpointOptions, FileContentEntry,
    FileProjection, FileState, WorkspaceRestoreResult,
};

/// File checkpoint engine rebuilt on top of the Git object store
/// (authoritative model). The manager drives ref operations directly:
/// actor edit refs hold per-actor file edits (`apply_agent_edit`),
/// review/feature/main refs carry the submit/merge DAG, and restore
/// expands target trees. `FileCheckpoint` / `FileState` are projections
/// over the commit graph.
pub struct FileCheckpointManager {
    pub(crate) store: ManagerStore,
    pub(crate) policy: ManagerPolicy,
    /// Time source for checkpoint creation timestamps. Tests inject a
    /// manual clock and advance it explicitly instead of sleeping.
    pub(crate) clock: CheckpointClock,
    /// Change-event feed: every recorded agent/manual edit publishes a
    /// `CheckpointEvent::FileChanged`. Absent when the manager is used
    /// without an event layer.
    pub(crate) event_bus: Option<CheckpointEventBus>,
    /// Workspace root the manager is bound to (from `FileCheckpointConfig`).
    /// Scoped captures (script diff, manual watcher) restrict their scope to
    /// this root; `None` disables them.
    pub(crate) workspace_root: Option<PathBuf>,
    /// Global default execution scope (from `FileCheckpointConfig`).
    /// Per-execution scopes inherit from it when they leave fields missing.
    pub(crate) default_scope: Option<wf_types::config::file_scope::ExecutionFileScope>,
    /// Entity id -> resolved `ActorId` (sub-execution isolation). Built at
    /// first actor resolution: a child execution whose parent is known in
    /// the index gets `parent.child(execution_id)`, so nested executions
    /// live in their own hierarchical partition.
    pub(crate) actor_index: ActorCache,
    /// Shared scoped-shell sampling state (foreground scopes + background
    /// sessions). Owned here so every `CheckpointSession` clone routes to
    /// the same registry instead of isolated per-handle maps.
    pub(crate) session_scopes: Arc<crate::scope::SessionScopeRegistry>,
    /// Staged multi-file operations awaiting their single atomic commit,
    /// keyed by session id string. Grouping is a commit trailer, never a
    /// persistence row. In-memory only: a restart drops staged groups while
    /// committed session trailers survive in the commit graph.
    pub(crate) pending_batches: Arc<DashMap<String, crate::file::git_write::PendingEditBatch>>,
    /// Undone edit-ref heads per actor, for redo after a local undo.
    /// Memory-cached with a SQLite mirror so redo survives a restart while
    /// committed history stays reachable from the refs.
    pub(crate) redo_stacks: Arc<crate::file::redo_store::RedoStackStore>,
    /// Unified checkpoint metrics collector. Clones share the same slot so
    /// a collector attached after construction still observes every handle.
    /// Absent collectors add zero overhead.
    checkpoint_metrics: Arc<std::sync::Mutex<Option<Arc<wf_metrics::CheckpointMetricsCollector>>>>,
    /// Revision hook shared by every clone so archive writes through any
    /// session advance the same durable execution revision.
    revision_hook: Arc<Mutex<Option<RevisionAdvanceHook>>>,
}

impl Clone for FileCheckpointManager {
    fn clone(&self) -> Self {
        Self {
            store: self.store.clone(),
            policy: self.policy.clone(),
            clock: self.clock.clone(),
            event_bus: self.event_bus.clone(),
            workspace_root: self.workspace_root.clone(),
            default_scope: self.default_scope.clone(),
            actor_index: self.actor_index.clone(),
            session_scopes: self.session_scopes.clone(),
            pending_batches: self.pending_batches.clone(),
            redo_stacks: self.redo_stacks.clone(),
            checkpoint_metrics: self.checkpoint_metrics.clone(),
            revision_hook: self.revision_hook.clone(),
        }
    }
}

impl FileCheckpointManager {
    /// Clone this manager with execution-scoped directory-policy checkpoint
    /// rules layered on top of its configured scan policy: structured ignore
    /// layers anchored at their policy roots and tracked prefixes that
    /// override user-side git ignores. Clones share storage, sessions and
    /// pending state, so the execution keeps one coherent checkpoint history.
    pub fn with_directory_policy_checkpoint_rules(
        &self,
        ignore_layers: &[wf_types::config::CheckpointIgnoreLayer],
        force_include_prefixes: &[String],
    ) -> Self {
        let mut scoped = self.clone();
        for layer in ignore_layers {
            if !scoped
                .policy
                .scan_config
                .policy_ignore_layers
                .contains(layer)
            {
                scoped
                    .policy
                    .scan_config
                    .policy_ignore_layers
                    .push(layer.clone());
            }
        }
        for prefix in force_include_prefixes {
            let normalized = prefix.trim_matches('/').to_string();
            if normalized.is_empty() {
                continue;
            }
            let relative = if let Some(root) = self.workspace_root.as_ref() {
                let root_str = root.to_string_lossy().replace('\\', "/");
                let root_norm = root_str.trim_end_matches('/');
                normalized
                    .strip_prefix(&format!("{root_norm}/"))
                    .map(str::to_string)
                    .unwrap_or(normalized)
            } else {
                normalized
            };
            if !scoped
                .policy
                .scan_config
                .force_include_prefixes
                .contains(&relative)
            {
                scoped
                    .policy
                    .scan_config
                    .force_include_prefixes
                    .push(relative);
            }
        }
        scoped
    }

    /// Build the complete scan configuration for one operation: manager
    /// policy (operator patterns, directory-policy layers, force-include
    /// prefixes, size cap), caller-supplied extra patterns and storage
    /// database exclusions. Every capture/restore/undo/preview/sync scan
    /// goes through this builder so no entry point drops policy rules.
    pub(crate) fn scan_config_for(
        &self,
        base_dir: &std::path::Path,
        opts: &FileCheckpointOptions,
    ) -> crate::scan::ScanConfig {
        let mut custom_ignore_patterns = self.policy.scan_config.custom_ignore_patterns.clone();
        for pattern in &opts.custom_ignore_patterns {
            if !custom_ignore_patterns.contains(pattern) {
                custom_ignore_patterns.push(pattern.clone());
            }
        }
        if let Ok(storage) = self.storage_ref() {
            for pattern in
                crate::scan::storage_exclude_patterns(base_dir, storage.db_path().as_deref())
            {
                if !custom_ignore_patterns.contains(&pattern) {
                    custom_ignore_patterns.push(pattern);
                }
            }
        }
        crate::scan::ScanConfig {
            custom_ignore_patterns,
            policy_ignore_layers: self.policy.scan_config.policy_ignore_layers.clone(),
            force_include_prefixes: self.policy.scan_config.force_include_prefixes.clone(),
            failure_behavior: opts.failure_behavior,
            max_file_size: self.policy.scan_config.max_file_size,
        }
    }

    /// Build a workspace scanner using the unified scan configuration.
    /// `delegate_user_git` enables the user's repository ignore oracle for
    /// capture-like and restore-side scans alike; when delegation fails the
    /// scan marks itself unverified so restore can avoid unverified deletes.
    pub(crate) fn scanner_for(
        &self,
        base_dir: &std::path::Path,
        opts: &FileCheckpointOptions,
        delegate_user_git: bool,
    ) -> crate::scan::WorkspaceScanner {
        let scanner = crate::scan::WorkspaceScanner::new(self.scan_config_for(base_dir, opts));
        if delegate_user_git {
            scanner.with_user_repo_root(crate::git_store::external::discover_repo_root(base_dir))
        } else {
            scanner
        }
    }

    /// Global default execution scope inherited by executions without an
    /// explicit override.
    pub fn default_scope(&self) -> Option<&wf_types::config::file_scope::ExecutionFileScope> {
        self.default_scope.as_ref()
    }

    /// Whether this manager's checkpoint store is self-contained. Borrowed
    /// baselines depend on an external repository and are never fully
    /// self-contained.
    pub fn self_contained(&self) -> bool {
        !matches!(
            self.policy.baseline_mode,
            Some(wf_types::config::file_checkpoint::BaselineMode::Borrow)
        )
    }

    /// Human-readable reason when the store is not self-contained.
    pub fn self_contained_blocker(&self) -> Option<String> {
        if self.self_contained() {
            return None;
        }
        Some(
            "baseline mode is borrow; checkpoint objects depend on the external repository"
                .to_string(),
        )
    }

    /// Attach the unified checkpoint metrics collector. Creation, restore
    /// and cleanup paths record into it; absent collectors add zero
    /// overhead. Shared across clones, so late attachment still observes
    /// every handle.
    pub fn set_checkpoint_metrics(&self, metrics: Arc<wf_metrics::CheckpointMetricsCollector>) {
        *wf_common::lock::lock_ok(self.checkpoint_metrics.lock()) = Some(metrics);
    }

    /// Attached metrics collector for observability of best-effort paths.
    pub fn checkpoint_metrics_for_observability(
        &self,
    ) -> Option<Arc<wf_metrics::CheckpointMetricsCollector>> {
        wf_common::lock::lock_ok(self.checkpoint_metrics.lock()).clone()
    }

    /// Attach the archive revision hook. Git commits cannot join the
    /// revision table transaction, so a failed advance is left for
    /// reconciliation instead of rolling back the committed archive.
    pub fn set_revision_hook(&self, hook: RevisionAdvanceHook) {
        *wf_common::lock::lock_ok(self.revision_hook.lock()) = Some(hook);
    }

    pub(crate) fn notify_revision(&self, execution_id: &str, archive_hash: String) {
        let Some(hook) = wf_common::lock::lock_ok(self.revision_hook.lock()).clone() else {
            return;
        };
        hook(execution_id, archive_hash);
    }

    pub(crate) fn checkpoint_metrics(&self) -> Option<Arc<wf_metrics::CheckpointMetricsCollector>> {
        self.checkpoint_metrics_for_observability()
    }
}
