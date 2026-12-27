//! `CheckpointSession` — per-execution handle that replaces the old
//! `wf_tools::ToolSideEffectObserver` trait.
//!
//! Tool contexts carry `Option<CheckpointSession>` (cloned cheaply via
//! `Arc<ScopeCapture>`). When `Some`, file and shell tools call methods on
//! the session directly instead of routing through a trait object. The
//! session in turn delegates to `FileCheckpointManager` and `ScopeCapture`.

use std::path::PathBuf;
use std::sync::Arc;

use crate::FileCheckpointManager;
use checkpoint_base::ActorId;

use super::scope::ScopeCapture;
use wf_types::effect::{FileMutation, ScopeOutcome, SessionBoundary};

/// Direct replacement for the old observer trait `notify_*` family. The
/// methods below are the tool-layer surface: each maps to one internal
/// record, all ordered by the session's monotonic `sequence`.
pub struct CheckpointSession {
    manager: FileCheckpointManager,
    actor: ActorId,
    entity_id: String,
    workspace_root: Option<PathBuf>,
    capture: Arc<ScopeCapture>,
    scope: Option<wf_types::config::file_scope::ResolvedFileScope>,
}

impl Clone for CheckpointSession {
    fn clone(&self) -> Self {
        Self {
            manager: self.manager.clone(),
            actor: self.actor.clone(),
            entity_id: self.entity_id.clone(),
            workspace_root: self.workspace_root.clone(),
            capture: self.capture.clone(),
            scope: self.scope.clone(),
        }
    }
}

impl CheckpointSession {
    /// Build the session for an execution. The actor is resolved with the
    /// existing entity hierarchy so nested executions stay isolated.
    pub fn new(
        manager: FileCheckpointManager,
        entity_id: &str,
        parent_execution_id: Option<&str>,
    ) -> Result<Self, checkpoint_base::CheckpointError> {
        Self::new_with_scope(manager, entity_id, parent_execution_id, None)
    }

    /// Build a session snapshotting the execution scope. Precise reports
    /// outside the checkpoint prefixes are filtered before reaching the
    /// object store; scope captures intersect the request with the same
    /// prefixes and skip when the intersection is empty.
    pub fn new_with_scope(
        manager: FileCheckpointManager,
        entity_id: &str,
        parent_execution_id: Option<&str>,
        scope: Option<wf_types::config::file_scope::ResolvedFileScope>,
    ) -> Result<Self, checkpoint_base::CheckpointError> {
        let actor = manager.resolve_actor(entity_id, parent_execution_id);
        let workspace_root = manager.workspace_root().map(|p| p.to_path_buf());
        let capture =
            ScopeCapture::new_with_scope(manager.clone(), actor.clone(), entity_id, scope.clone())?;
        Ok(Self {
            manager,
            actor,
            entity_id: entity_id.to_string(),
            workspace_root,
            capture: Arc::new(capture),
            scope,
        })
    }

    /// Build a session with a pre-resolved actor. Skips re-registering in
    /// the actor index.
    pub fn with_actor(
        manager: FileCheckpointManager,
        actor: ActorId,
        entity_id: &str,
    ) -> Result<Self, checkpoint_base::CheckpointError> {
        Self::with_actor_and_scope(manager, actor, entity_id, None)
    }

    /// Build a scoped session with a pre-resolved actor.
    pub fn with_actor_and_scope(
        manager: FileCheckpointManager,
        actor: ActorId,
        entity_id: &str,
        scope: Option<wf_types::config::file_scope::ResolvedFileScope>,
    ) -> Result<Self, checkpoint_base::CheckpointError> {
        let workspace_root = manager.workspace_root().map(|p| p.to_path_buf());
        let capture =
            ScopeCapture::new_with_scope(manager.clone(), actor.clone(), entity_id, scope.clone())?;
        Ok(Self {
            manager,
            actor,
            entity_id: entity_id.to_string(),
            workspace_root,
            capture: Arc::new(capture),
            scope,
        })
    }

    /// Snapshotted execution scope, if the session was built scoped.
    pub fn scope(&self) -> Option<&wf_types::config::file_scope::ResolvedFileScope> {
        self.scope.as_ref()
    }

    /// The resolved actor partition.
    pub fn actor(&self) -> &ActorId {
        &self.actor
    }

    /// Entity id this session was created for.
    pub fn entity_id(&self) -> &str {
        &self.entity_id
    }

    /// Workspace root snapshotted at session creation time. A later root
    /// change on the manager does not affect sessions already built: their
    /// capture domain stays pinned to the root they started with.
    pub fn workspace_root(&self) -> Option<&PathBuf> {
        self.workspace_root.as_ref()
    }

    /// Archive ref backing this execution's context archive.
    pub fn context_archive_ref(&self) -> String {
        crate::archive::context_archive_ref(&self.entity_id)
    }

    /// Append files to this execution's context archive. Used by
    /// compaction ingest (tool output originals) and handoff (block
    /// sources plus the index). Returns the new ref head and per-path
    /// blob ids for pointer construction.
    pub fn archive_write_files(
        &self,
        files: &std::collections::HashMap<String, Vec<u8>>,
    ) -> Result<crate::archive::ArchiveWriteOutcome, checkpoint_base::CheckpointError> {
        self.manager.archive_write_files(&self.entity_id, files)
    }

    /// Read one archived blob by id.
    pub fn archive_read_blob(
        &self,
        blob_id: &str,
    ) -> Result<Vec<u8>, checkpoint_base::CheckpointError> {
        self.manager.archive_read_blob(blob_id)
    }

    /// Read one archived path at this execution's archive ref head.
    pub fn archive_read_file(
        &self,
        path: &str,
    ) -> Result<Vec<u8>, checkpoint_base::CheckpointError> {
        self.manager.archive_read_file(&self.entity_id, path)
    }

    // ---- direct tool-layer API (replaces notify_*) ----

    /// Replace `notify_precise`. Writes a precise file event into the actor
    /// partition. Returns per-item stats so the tool layer can log
    /// out-of-scope and failed items with execution context instead of
    /// dropping them silently. Out-of-workspace mutations are skipped but
    /// reported in `stats.out_of_scope`.
    pub fn record_file_mutation(
        &self,
        execution_id: &str,
        mutation: FileMutation,
    ) -> crate::PreciseApplyStats {
        if let Some(scope) = self.scope.as_ref() {
            if !scope.enabled {
                return crate::PreciseApplyStats {
                    applied: 0,
                    failed: Vec::new(),
                    out_of_scope: vec![mutation.path.display().to_string()],
                };
            }
            if scope.checkpoint_prefixes.is_empty() {
                tracing::warn!(
                    entity = %self.entity_id,
                    execution = %execution_id,
                    path = %mutation.path.display(),
                    "record_file_mutation filtered: checkpoint prefixes deny everything"
                );
                return crate::PreciseApplyStats {
                    applied: 0,
                    failed: Vec::new(),
                    out_of_scope: vec![mutation.path.display().to_string()],
                };
            }
            {
                let path_str = mutation.path.to_string_lossy().to_string();
                let inside = scope.checkpoint_prefixes.iter().any(|bound| {
                    wf_types::config::file_scope::scope_path_contains(bound, &path_str)
                });
                if !inside {
                    tracing::warn!(
                        entity = %self.entity_id,
                        execution = %execution_id,
                        path = %mutation.path.display(),
                        "record_file_mutation filtered: outside checkpoint prefixes"
                    );
                    return crate::PreciseApplyStats {
                        applied: 0,
                        failed: Vec::new(),
                        out_of_scope: vec![mutation.path.display().to_string()],
                    };
                }
            }
        }
        let Some(root) = self.workspace_root.clone() else {
            tracing::debug!(
                entity = %self.entity_id,
                execution = %execution_id,
                path = %mutation.path.display(),
                "record_file_mutation skipped: no workspace root"
            );
            return crate::PreciseApplyStats {
                applied: 0,
                failed: Vec::new(),
                out_of_scope: vec![mutation.path.display().to_string()],
            };
        };
        let kind = match &mutation.operation {
            wf_types::effect::FileOperation::Created => crate::PreciseFileEventKind::Created,
            wf_types::effect::FileOperation::Modified => crate::PreciseFileEventKind::Modified,
            wf_types::effect::FileOperation::Deleted => crate::PreciseFileEventKind::Deleted,
            wf_types::effect::FileOperation::Renamed { from } => {
                crate::PreciseFileEventKind::Renamed { from: from.clone() }
            }
        };
        let mut event = crate::PreciseFileEvent::new(mutation.path.clone(), kind);
        if let (Some(bytes), Some(hash)) = (mutation.new_content, mutation.new_hash) {
            event = event.with_content(bytes, hash);
        }
        match self.manager.apply_precise_file_events(
            &self.actor,
            &root,
            std::slice::from_ref(&event),
            self.manager.failure_behavior(),
        ) {
            Ok(stats) => {
                if !stats.out_of_scope.is_empty() || !stats.failed.is_empty() {
                    tracing::warn!(
                        entity = %self.entity_id,
                        execution = %execution_id,
                        path = %mutation.path.display(),
                        out_of_scope = ?stats.out_of_scope,
                        failed = ?stats.failed,
                        "record_file_mutation partially applied"
                    );
                }
                stats
            }
            Err(err) => {
                tracing::warn!(
                    entity = %self.entity_id,
                    execution = %execution_id,
                    path = %mutation.path.display(),
                    error = %err,
                    "record_file_mutation apply failed"
                );
                crate::PreciseApplyStats {
                    applied: 0,
                    failed: vec![mutation.path.display().to_string()],
                    out_of_scope: Vec::new(),
                }
            }
        }
    }

    /// Replace `notify_scope_begin`. Returns the resolved scope path (the
    /// intersection of the requested directory and the workspace root).
    pub fn begin_scope(&self, execution_id: &str, scope_dir: &std::path::Path) -> Option<PathBuf> {
        self.capture.begin_scope(execution_id, scope_dir)
    }

    /// Replace `notify_scope_end`. Returns true only when the scope diff was
    /// applied with at least one change. No-change, skipped and failed
    /// outcomes all report false so callers never mistake an empty diff for
    /// a successful write.
    pub fn end_scope(&self, scope_dir: &std::path::Path, outcome: ScopeOutcome) -> bool {
        if outcome.terminated {
            matches!(
                self.capture
                    .end_scope(&outcome.execution_id, scope_dir, true),
                crate::scope::ScopeEndOutcome::Applied { .. }
            )
        } else {
            tracing::warn!(
                entity = %self.entity_id,
                execution = %outcome.execution_id,
                scope = %scope_dir.display(),
                detail = ?outcome.detail,
                "shell process may still be alive; sampling marked incomplete, not complete"
            );
            false
        }
    }

    pub async fn acquire_scoped_write(
        &self,
        execution_id: &str,
        scope_dir: &std::path::Path,
    ) -> crate::ShellWindowOutcome {
        self.capture
            .acquire_scoped_write(execution_id, scope_dir)
            .await
    }

    pub fn blocking_acquire_scoped_write(
        &self,
        execution_id: &str,
        scope_dir: &std::path::Path,
    ) -> crate::ShellWindowOutcome {
        self.capture
            .blocking_acquire_scoped_write(execution_id, scope_dir)
    }

    pub fn try_acquire_scoped_write(
        &self,
        scope_dir: &std::path::Path,
    ) -> crate::ShellWindowOutcome {
        self.capture.try_acquire_scoped_write(scope_dir)
    }

    pub async fn acquire_unknown(&self, execution_id: &str) -> crate::ShellWindowOutcome {
        self.capture.acquire_unknown(execution_id).await
    }

    pub fn blocking_acquire_unknown(&self, execution_id: &str) -> crate::ShellWindowOutcome {
        self.capture.blocking_acquire_unknown(execution_id)
    }

    /// Async scope begin for async tool handlers: blocking scan runs on the
    /// blocking pool.
    pub async fn begin_scope_async(
        &self,
        execution_id: String,
        scope_dir: PathBuf,
    ) -> Option<PathBuf> {
        self.capture
            .begin_scope_async(execution_id, scope_dir)
            .await
    }

    /// Async scope end for async tool handlers. Returns true only when applied.
    pub async fn end_scope_async(&self, scope_dir: PathBuf, outcome: ScopeOutcome) -> bool {
        if outcome.terminated {
            matches!(
                self.capture
                    .end_scope_async(outcome.execution_id.clone(), scope_dir, true)
                    .await,
                crate::scope::ScopeEndOutcome::Applied { .. }
            )
        } else {
            tracing::warn!(
                entity = %self.entity_id,
                execution = %outcome.execution_id,
                scope = %scope_dir.display(),
                detail = ?outcome.detail,
                "shell process may still be alive; sampling marked incomplete, not complete"
            );
            false
        }
    }

    /// Replace `notify_session_started`.
    pub fn begin_session(&self, boundary: SessionBoundary) {
        if let Some(scope_dir) = boundary.scope_dir.as_ref() {
            self.capture.begin_session(&boundary.session_id, scope_dir);
        }
    }

    /// Replace `notify_session_command_finished`.
    pub fn session_command_finished(&self, boundary: SessionBoundary) {
        self.capture
            .session_command_finished(&boundary.session_id, &boundary.execution_id);
    }

    /// Replace `notify_session_finished`.
    pub fn end_session(&self, boundary: SessionBoundary) {
        self.capture
            .end_session(&boundary.session_id, &boundary.execution_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use wf_types::effect::FileOperation;

    #[test]
    fn session_builds_actor_partition() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager = FileCheckpointManager::new_in_memory().unwrap();
        manager.set_workspace_root(Some(dir.path().to_path_buf()));
        let session = CheckpointSession::new(manager.clone(), "agent-1", None).unwrap();
        // No panic means actor resolve worked.
        let _ = session.actor();
    }

    #[test]
    fn record_file_mutation_does_not_panic() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager = FileCheckpointManager::new_in_memory().unwrap();
        manager.set_workspace_root(Some(dir.path().to_path_buf()));
        let session = CheckpointSession::new(manager.clone(), "agent-1", None).unwrap();

        session.record_file_mutation(
            "exec-1",
            FileMutation::new(PathBuf::from("/tmp/outside.txt"), FileOperation::Created),
        );
    }

    #[test]
    fn begin_scope_returns_none_for_out_of_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager = FileCheckpointManager::new_in_memory().unwrap();
        manager.set_workspace_root(Some(dir.path().to_path_buf()));
        let session = CheckpointSession::new(manager.clone(), "agent-1", None).unwrap();
        assert!(session
            .begin_scope("exec-1", std::path::Path::new("/proc"))
            .is_none());
    }

    #[test]
    fn precise_outside_checkpoint_prefix_is_filtered() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager = FileCheckpointManager::new_in_memory().unwrap();
        manager.set_workspace_root(Some(dir.path().to_path_buf()));
        let frontend = dir.path().join("frontend");
        std::fs::create_dir_all(&frontend).unwrap();
        let scope = wf_types::config::file_scope::ResolvedFileScope {
            conflict_mode_overrides: Vec::new(),
            enabled: true,
            read_prefixes: vec![dir.path().to_string_lossy().to_string()],
            write_prefixes: vec![frontend.to_string_lossy().to_string()],
            checkpoint_prefixes: vec![frontend.to_string_lossy().to_string()],
            untracked_write_prefixes: Vec::new(),
            workdir: None,
            checkpoint_ignore_patterns: Vec::new(),
            checkpoint_force_include_prefixes: Vec::new(),
        };
        let session =
            CheckpointSession::new_with_scope(manager, "agent-1", None, Some(scope)).unwrap();
        let outside = dir.path().join("backend/out.txt");
        let stats = session.record_file_mutation(
            "exec-1",
            FileMutation::new(outside.clone(), FileOperation::Created),
        );
        assert_eq!(stats.applied, 0);
        assert_eq!(stats.out_of_scope.len(), 1);
    }

    #[test]
    fn scoped_begin_scope_skips_when_intersection_empty() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager = FileCheckpointManager::new_in_memory().unwrap();
        manager.set_workspace_root(Some(dir.path().to_path_buf()));
        std::fs::create_dir_all(dir.path().join("frontend")).unwrap();
        std::fs::create_dir_all(dir.path().join("backend")).unwrap();
        let scope = wf_types::config::file_scope::ResolvedFileScope {
            conflict_mode_overrides: Vec::new(),
            enabled: true,
            read_prefixes: vec![dir.path().to_string_lossy().to_string()],
            write_prefixes: vec![dir.path().join("frontend").to_string_lossy().to_string()],
            checkpoint_prefixes: vec![dir.path().join("frontend").to_string_lossy().to_string()],
            untracked_write_prefixes: Vec::new(),
            workdir: None,
            checkpoint_ignore_patterns: Vec::new(),
            checkpoint_force_include_prefixes: Vec::new(),
        };
        let session =
            CheckpointSession::new_with_scope(manager, "agent-1", None, Some(scope)).unwrap();
        assert!(session
            .begin_scope("exec-1", &dir.path().join("backend"))
            .is_none());
        assert!(session
            .begin_scope("exec-1", &dir.path().join("frontend"))
            .is_some());
    }

    #[test]
    fn empty_checkpoint_prefix_denies_precise_mutation() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager = FileCheckpointManager::new_in_memory().unwrap();
        manager.set_workspace_root(Some(dir.path().to_path_buf()));
        let target = dir.path().join("a.txt");
        std::fs::write(&target, b"data").unwrap();
        let scope = wf_types::config::file_scope::ResolvedFileScope {
            conflict_mode_overrides: Vec::new(),
            enabled: true,
            read_prefixes: vec![dir.path().to_string_lossy().to_string()],
            write_prefixes: vec![dir.path().to_string_lossy().to_string()],
            checkpoint_prefixes: vec![],
            untracked_write_prefixes: Vec::new(),
            workdir: None,
            checkpoint_ignore_patterns: Vec::new(),
            checkpoint_force_include_prefixes: Vec::new(),
        };
        let session =
            CheckpointSession::new_with_scope(manager, "agent-1", None, Some(scope)).unwrap();
        let stats = session
            .record_file_mutation("exec-1", FileMutation::new(target, FileOperation::Modified));
        assert_eq!(stats.applied, 0);
        assert_eq!(stats.out_of_scope.len(), 1);
    }
}
