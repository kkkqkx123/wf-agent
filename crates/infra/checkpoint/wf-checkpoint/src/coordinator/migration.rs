use checkpoint_base::error::CheckpointError;
use checkpoint_base::version_manager::VersionManager;
use checkpoint_state::state::CheckpointStateManager;
use wf_types::checkpoint::BaseCheckpointCore;

/// Format version stamped on a stored checkpoint blob. Both checkpoint types
/// share the same core shape, so one blanket implementation covers them.
pub trait CheckpointVersion: Send + Sync {
    fn format_version(&self) -> Option<&str>;
}

impl<TDelta, TSnapshot> CheckpointVersion for BaseCheckpointCore<TDelta, TSnapshot>
where
    TDelta: Send + Sync,
    TSnapshot: Send + Sync,
{
    fn format_version(&self) -> Option<&str> {
        self.format_version.as_deref()
    }
}

/// Load a checkpoint blob after checking its format version against the
/// single supported version. Rows at any other version fail with
/// `VersionIncompatible`; there is no migration path.
pub async fn load_version_checked<M>(
    manager: &M,
    version_manager: &VersionManager,
    checkpoint_id: &str,
) -> Result<M::Checkpoint, CheckpointError>
where
    M: CheckpointStateManager,
    M::Checkpoint: CheckpointVersion,
{
    let checkpoint =
        manager
            .load(checkpoint_id)
            .await?
            .ok_or_else(|| CheckpointError::NotFound {
                id: checkpoint_id.to_string(),
            })?;

    let version = checkpoint
        .format_version()
        .ok_or_else(|| CheckpointError::Validation {
            reason: "checkpoint missing format version".to_string(),
        })?;

    version_manager.ensure_compatible(version)?;
    Ok(checkpoint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
    struct VersionedCheckpoint {
        id: String,
        format_version: Option<String>,
    }

    impl CheckpointVersion for VersionedCheckpoint {
        fn format_version(&self) -> Option<&str> {
            self.format_version.as_deref()
        }
    }

    struct StubManager {
        checkpoints: HashMap<String, VersionedCheckpoint>,
    }

    impl StubManager {
        fn empty() -> Self {
            Self {
                checkpoints: HashMap::new(),
            }
        }

        fn insert(&mut self, checkpoint: VersionedCheckpoint) {
            self.checkpoints.insert(checkpoint.id.clone(), checkpoint);
        }

        fn stored(id: &str, version: Option<&str>) -> VersionedCheckpoint {
            VersionedCheckpoint {
                id: id.to_string(),
                format_version: version.map(str::to_string),
            }
        }
    }

    impl CheckpointStateManager for StubManager {
        type Checkpoint = VersionedCheckpoint;

        async fn save(
            &self,
            _checkpoint: &VersionedCheckpoint,
            _entity_type: &str,
            _entity_id: &str,
        ) -> Result<(), CheckpointError> {
            Ok(())
        }

        async fn load(&self, id: &str) -> Result<Option<VersionedCheckpoint>, CheckpointError> {
            Ok(self.checkpoints.get(id).cloned())
        }

        async fn load_batch(
            &self,
            ids: &[String],
        ) -> Result<Vec<Option<VersionedCheckpoint>>, CheckpointError> {
            Ok(ids
                .iter()
                .map(|id| self.checkpoints.get(id).cloned())
                .collect())
        }

        async fn delete(&self, _id: &str) -> Result<bool, CheckpointError> {
            Ok(false)
        }

        async fn list_by_entity(
            &self,
            _entity_id: &str,
        ) -> Result<Vec<wf_types::storage::CheckpointStorageMetadata>, CheckpointError> {
            Ok(Vec::new())
        }

        async fn get_latest(
            &self,
            _entity_id: &str,
        ) -> Result<Option<wf_types::storage::CheckpointStorageMetadata>, CheckpointError> {
            Ok(None)
        }

        async fn load_metadata(
            &self,
            _id: &str,
        ) -> Result<Option<wf_types::storage::CheckpointStorageMetadata>, CheckpointError> {
            Ok(None)
        }

        async fn cleanup(
            &self,
            _entity_id: &str,
            _max_count: Option<u32>,
        ) -> Result<u64, CheckpointError> {
            Ok(0)
        }
    }

    #[tokio::test]
    async fn unknown_id_reports_not_found() {
        let manager = StubManager::empty();
        let err = load_version_checked(&manager, &VersionManager::new(), "nope")
            .await
            .unwrap_err();
        assert!(matches!(err, CheckpointError::NotFound { .. }));
    }

    #[tokio::test]
    async fn missing_format_version_is_rejected() {
        let mut manager = StubManager::empty();
        manager.insert(StubManager::stored("cp-1", None));
        let err = load_version_checked(&manager, &VersionManager::new(), "cp-1")
            .await
            .unwrap_err();
        assert!(
            matches!(err, CheckpointError::Validation { .. }),
            "version-less rows fail loudly instead of loading blind: {err:?}"
        );
    }

    #[tokio::test]
    async fn future_version_is_rejected_as_incompatible() {
        let mut manager = StubManager::empty();
        manager.insert(StubManager::stored("cp-1", Some("99")));
        let err = load_version_checked(&manager, &VersionManager::new(), "cp-1")
            .await
            .unwrap_err();
        match err {
            CheckpointError::VersionIncompatible { current, required } => {
                assert_eq!(current, "1");
                assert_eq!(required, "99");
            }
            other => panic!("expected VersionIncompatible, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn past_version_is_rejected_as_incompatible() {
        let mut manager = StubManager::empty();
        manager.insert(StubManager::stored("cp-1", Some("0")));
        let err = load_version_checked(&manager, &VersionManager::new(), "cp-1")
            .await
            .unwrap_err();
        assert!(
            matches!(err, CheckpointError::VersionIncompatible { .. }),
            "past versions are rejected, not migrated: {err:?}"
        );
    }

    #[tokio::test]
    async fn current_version_returns_stored_checkpoint() {
        let mut manager = StubManager::empty();
        manager.insert(StubManager::stored("cp-1", Some("1")));
        let loaded = load_version_checked(&manager, &VersionManager::new(), "cp-1")
            .await
            .unwrap();
        assert_eq!(loaded.id, "cp-1");
    }
}
