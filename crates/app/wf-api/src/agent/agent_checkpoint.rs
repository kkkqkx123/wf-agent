//! Agent loop checkpoint management through the unified coordinator store.
//!
//! Manual checkpoints share the checkpoint store and chain logic with the
//! engine-created ones: the coordinator decides the storage type, links the
//! chain and persists the blob, so listing, resume and audit observe a single
//! checkpoint history per agent loop. Restore replays the snapshot onto the
//! live entity when the loop is still registered.

use std::collections::BTreeMap;

use serde::Serialize;

use wf_checkpoint::coordinator::agent::AgentCheckpointCoordinator;
use wf_checkpoint::coordinator::agent::{progress_coords, snapshot_progress_coords};
use wf_checkpoint::coordinator::CheckpointCoordinator;
use wf_checkpoint::{AgentCheckpointStateManager, CheckpointStateManager};
use wf_execution_shared::types::state_manager::StateManager;
use wf_storage::adapter::base::BaseStorageAdapter;
use wf_types::checkpoint::base::{CheckpointStatus, CheckpointType};
use wf_types::checkpoint::CheckpointTiming;
use wf_types::Checkpoint;

use crate::infra::context::ApiContext;
use crate::infra::error::{not_found, ApiError, ApiResult};

/// Agent loop checkpoint statistics.
#[derive(Debug, Clone, Default, Serialize)]
pub struct AgentCheckpointStatistics {
    pub total: usize,
    pub by_type: BTreeMap<String, usize>,
    pub active: usize,
    /// Average blob size of the retained checkpoints (bytes).
    pub avg_blob_size: Option<u64>,
}

fn state_manager(ctx: &ApiContext) -> AgentCheckpointStateManager {
    AgentCheckpointStateManager::new(ctx.checkpoint_store.clone())
}

fn coordinator(ctx: &ApiContext) -> AgentCheckpointCoordinator {
    let mut coordinator = AgentCheckpointCoordinator::new(state_manager(ctx));
    if let Some(manager) = ctx.file_checkpoint_manager() {
        coordinator = coordinator.with_file_checkpoint_manager(manager.clone());
    }
    coordinator
}

/// Create a manual checkpoint for an agent loop.
///
/// A live loop is snapshotted through the engine integration (full runtime
/// state including the conversation); otherwise an empty snapshot seeds the
/// chain. The coordinator decides the storage type and links the chain, so
/// the caller only supplies an optional description recorded in the
/// checkpoint metadata.
pub async fn create(
    ctx: &ApiContext,
    agent_loop_id: &str,
    description: Option<String>,
) -> ApiResult<Checkpoint> {
    if let Some(entity) = ctx.agent_loop(agent_loop_id) {
        // Live manual creation goes through the single ordered gate
        // inside the integration entry; no separate ephemeral check here.
        let mut integration =
            wf_agent::checkpoint::AgentCheckpointIntegration::new(ctx.checkpoint_store.clone());
        if let Some(manager) = ctx.file_checkpoint_manager() {
            integration = integration.with_file_checkpoint_manager(manager.clone());
        }
        let checkpoint_id = integration
            .create_manual_checkpoint(&entity, description)
            .await
            .map_err(|e| match e {
                wf_checkpoint::CheckpointError::Validation { reason } => {
                    ApiError::Validation(reason)
                }
                wf_checkpoint::CheckpointError::Strategy(reason) => ApiError::execution(reason),
                _ => ApiError::execution(format!("checkpoint creation failed: {e}")),
            })?;
        // Read back by id: re-querying the latest is racy when an auto
        // checkpoint lands in the same millisecond as this manual one.
        if let Some(meta) = state_manager(ctx)
            .load_metadata(&checkpoint_id)
            .await
            .map_err(|e| ApiError::execution(format!("checkpoint lookup failed: {e}")))?
        {
            return Ok(meta);
        }
        return state_manager(ctx)
            .get_latest(agent_loop_id)
            .await
            .map_err(|e| ApiError::execution(format!("checkpoint lookup failed: {e}")))?
            .ok_or_else(|| not_found("checkpoint", &checkpoint_id));
    } else {
        // No live entity: fall back to the persisted execution record. An
        // ephemeral run persists its forced `temporary_mode` there, so a
        // manual creation after the loop went away must still be rejected;
        // otherwise the ephemeral chain could gain a seed snapshot.
        // Storage errors fail open to the existing behavior (a new seed
        // snapshot), never to a hard failure of an unrelated subsystem.
        let ephemeral = ctx
            .storage
            .agent_execution
            .load(agent_loop_id)
            .await
            .ok()
            .flatten()
            .and_then(|record| record.loop_config)
            .and_then(|c| c.temporary_mode)
            == Some(wf_types::agent_execution::TemporaryMode::Ephemeral);
        {
            use wf_checkpoint::coordinator::CheckpointCoordinator;
            let seed_coordinator = coordinator(ctx);
            if let Err((reject, message)) = wf_checkpoint::coordinator::base::check_manual_gate(
                ephemeral,
                seed_coordinator.storage_master_enabled(),
                true,
            ) {
                return Err(match reject {
                    wf_checkpoint::coordinator::base::ManualReject::Ephemeral => {
                        ApiError::Validation(message.to_string())
                    }
                    _ => ApiError::execution(message.to_string()),
                });
            }
        }
        let coordinator = coordinator(ctx);
        // Progress gate: the seed snapshot is identical on every call, so a
        // repeat manual creation with no live loop adds no information.
        // Merge back into the latest checkpoint instead of appending a
        // duplicate row. A metadata read failure is reported loudly and
        // proceeds fail-open so a storage fault never masquerades as
        // no-progress.
        match state_manager(ctx).get_latest(agent_loop_id).await {
            Ok(Some(latest)) => {
                if progress_coords(&latest)
                    == snapshot_progress_coords(&empty_snapshot(agent_loop_id))
                {
                    return merge_back(&coordinator, agent_loop_id, latest, description).await;
                }
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(
                    agent_loop_id = %agent_loop_id,
                    error = %err,
                    "seed duplicate gate unreadable; proceeding fail-open"
                );
            }
        }
        let mut prepare = coordinator
            .prepare(agent_loop_id, CheckpointTiming::Manual)
            .await
            .map_err(|e| ApiError::execution(format!("checkpoint creation failed: {e}")))?;
        wf_checkpoint::coordinator::base::stamp_seed_marker(&mut prepare);
        if let Some(text) = description {
            prepare
                .metadata
                .get_or_insert_default()
                .insert("description".to_string(), serde_json::json!(text));
        }
        let checkpoint = coordinator
            .build(prepare, empty_snapshot(agent_loop_id))
            .await
            .map_err(|e| ApiError::execution(format!("checkpoint creation failed: {e}")))?;
        coordinator
            .validate_checkpoint(&checkpoint)
            .await
            .map_err(|e| ApiError::execution(format!("checkpoint creation failed: {e}")))?;
        coordinator
            .persist(&checkpoint, agent_loop_id)
            .await
            .map_err(|e| ApiError::execution(format!("checkpoint creation failed: {e}")))?;
        let _ = coordinator
            .run_post_persist(&checkpoint.id, agent_loop_id, true, None)
            .await;
        // Manual seed rows are durability points for later restores:
        // drain async projection before returning the id so callers never
        // observe a state row without its file association.
        coordinator.wait_for_persistence().await;
        // Return the checkpoint just built, reloaded by id: re-querying the
        // latest is racy when two checkpoints share a millisecond timestamp.
        return state_manager(ctx)
            .load_metadata(&checkpoint.id)
            .await
            .map_err(|e| ApiError::execution(format!("checkpoint lookup failed: {e}")))?
            .ok_or_else(|| not_found("checkpoint", &checkpoint.id));
    }
}

/// Merge a duplicate creation back into the latest checkpoint: a new caller
/// description is written back onto the stored blob, otherwise the latest
/// row is returned as-is. No new checkpoint row is ever persisted here. When
/// cleanup removed the target first, the stored latest is returned as-is so
/// a lossless race never surfaces as an execution failure.
async fn merge_back(
    coordinator: &AgentCheckpointCoordinator,
    agent_loop_id: &str,
    latest: Checkpoint,
    description: Option<String>,
) -> ApiResult<Checkpoint> {
    if let Some(text) = description {
        let current = latest
            .custom_fields
            .as_ref()
            .and_then(|fields| fields.get("description"))
            .and_then(|v| v.as_str());
        if current != Some(text.as_str()) {
            match coordinator
                .merge_description_back(&latest.id, agent_loop_id, &text)
                .await
            {
                Ok(merged) => return Ok(merged),
                Err(wf_checkpoint::CheckpointError::NotFound { id }) => {
                    tracing::warn!(
                        checkpoint_id = %id,
                        agent_loop_id = %agent_loop_id,
                        "merge target cleaned up; returning latest without description write-back"
                    );
                    return Ok(latest);
                }
                Err(e) => {
                    return Err(ApiError::execution(format!("checkpoint merge failed: {e}")));
                }
            }
        }
    }
    Ok(latest)
}

/// Seed snapshot for an agent loop with no live state to read.
fn empty_snapshot(agent_loop_id: &str) -> wf_types::checkpoint::agent::AgentStateSnapshot {
    wf_types::checkpoint::agent::AgentStateSnapshot {
        authorization: None,
        agent_loop_id: agent_loop_id.to_string(),
        status: "running".into(),
        current_iteration: 0,
        tool_call_count: 0,
        conversation_snapshot: None,
        conversation_view: None,
        message_seq_start: None,
        message_seq_end: None,
        message_next_seq: None,
        conversation_ledger: None,
        conversation_tracker: None,
        conversation_compaction: None,
        conversation_anchors: None,

        tool_call_history: None,
        is_streaming: None,
        variable_snapshots: None,
        error: None,
        started_at: Some(wf_common::now()),
        completed_at: None,
        error_records: None,
        retry_totals: None,
        interruption_records: None,
        event_records: None,
        iteration_history: None,
        current_iteration_record: None,
        stream_message: None,
        pending_tool_call_ids: None,
        trigger_state: None,
        hierarchy: None,
        messages: None,
        tool_discovery_state: None,
        permanently_failed_tools: None,
        loop_config: None,
    }
}

/// Restore an agent loop from a checkpoint: verifies ownership, restores the
/// full state through the coordinator (delta chains resolved) and replays it
/// onto the live entity when the loop is still registered.
pub async fn restore(
    ctx: &ApiContext,
    agent_loop_id: &str,
    checkpoint_id: &str,
) -> ApiResult<Checkpoint> {
    let coordinator = coordinator(ctx);
    let restored = coordinator.restore(checkpoint_id).await.map_err(|e| {
        if matches!(e, wf_checkpoint::CheckpointError::NotFound { .. }) {
            not_found("checkpoint", checkpoint_id)
        } else if matches!(e, wf_checkpoint::CheckpointError::Validation { .. }) {
            ApiError::Validation(format!("checkpoint restore rejected: {e}"))
        } else {
            ApiError::execution(format!("checkpoint restore failed: {e}"))
        }
    })?;
    if restored.snapshot.agent_loop_id != agent_loop_id {
        return Err(ApiError::Validation(format!(
            "checkpoint {checkpoint_id} does not belong to agent loop {agent_loop_id}"
        )));
    }
    let snapshot = restored.snapshot;

    if let Some(entity) = ctx.agent_loop(agent_loop_id) {
        let status = parse_checkpoint_status(&snapshot.status)?;
        let iteration_history = snapshot
            .iteration_history
            .unwrap_or_default()
            .into_iter()
            .map(|value| {
                serde_json::from_value(value).map_err(|e| {
                    ApiError::Validation(format!("checkpoint carries corrupt iteration: {e}"))
                })
            })
            .collect::<ApiResult<Vec<_>>>()?;
        let tool_discovery = match snapshot.tool_discovery_state {
            None => Default::default(),
            Some(v) => serde_json::from_value(v).map_err(|e| {
                ApiError::Validation(format!("checkpoint carries corrupt discovery: {e}"))
            })?,
        };
        let mut state = entity.state.write().await;
        state
            .restore_from_snapshot(wf_agent::state::AgentLoopStateSnapshot {
                authorization: snapshot.authorization.clone().unwrap_or_default(),
                status,
                current_iteration: snapshot.current_iteration,
                tool_call_count: snapshot.tool_call_count,
                iteration_history,
                start_time: snapshot.started_at.unwrap_or(wf_common::now()),
                end_time: snapshot.completed_at,
                error: snapshot.error,
                error_records: Vec::new(),
                retry_totals: snapshot.retry_totals.unwrap_or_default(),
                variable_snapshots: snapshot
                    .variable_snapshots
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(name, var)| (name, var.value))
                    .collect(),
                tool_discovery,
                pending_tool_calls: snapshot
                    .pending_tool_call_ids
                    .unwrap_or_default()
                    .into_iter()
                    .collect(),
                completed_tool_results: std::collections::HashMap::new(),
                interruption_records: snapshot.interruption_records.unwrap_or_default(),
                event_records: snapshot.event_records.unwrap_or_default(),
                locked_tool_call_protocol: None,
                timeout_count: 0,
                permanently_failed_tools: snapshot
                    .permanently_failed_tools
                    .unwrap_or_default()
                    .into_iter()
                    .collect(),
                scope_violation_streak: 0,
            })
            .await
            .map_err(|e| ApiError::execution(format!("state restore failed: {e}")))?;
    } else {
        // The checkpoint is already persisted; a loop that is not currently
        // running has no live state to replay, so the restore is idempotent:
        // it does not fail for an absent loop.
        tracing::warn!(
            target: "wf_api",
            agent_loop_id,
            checkpoint_id,
            "restore: agent loop is not running; checkpoint left as-is"
        );
    }

    state_manager(ctx)
        .load_metadata(checkpoint_id)
        .await
        .map_err(|e| ApiError::execution(format!("checkpoint lookup failed: {e}")))?
        .ok_or_else(|| not_found("checkpoint", checkpoint_id))
}

/// Checkpoints of one agent loop, newest first.
pub async fn list(ctx: &ApiContext, agent_loop_id: &str) -> ApiResult<Vec<Checkpoint>> {
    let mut checkpoints = state_manager(ctx)
        .list_by_entity(agent_loop_id)
        .await
        .map_err(|e| ApiError::execution(format!("checkpoint lookup failed: {e}")))?;
    // Newest first; tie-break on id so same-millisecond checkpoints keep a
    // stable, deterministic order regardless of the store's iteration order.
    checkpoints.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then_with(|| b.id.cmp(&a.id)));
    Ok(checkpoints)
}

/// Checkpoint chains of one agent loop: consecutive checkpoints grouped by
/// their chain root, each chain ordered oldest first.
pub async fn chain(ctx: &ApiContext, agent_loop_id: &str) -> ApiResult<Vec<Vec<Checkpoint>>> {
    let checkpoints = list(ctx, agent_loop_id).await?;
    let mut chains: BTreeMap<String, Vec<Checkpoint>> = BTreeMap::new();
    for checkpoint in checkpoints {
        let root = checkpoint
            .chain_root_id
            .clone()
            .unwrap_or_else(|| checkpoint.id.to_string());
        chains.entry(root).or_default().push(checkpoint);
    }
    let mut result: Vec<Vec<Checkpoint>> = chains.into_values().collect();
    for chain in &mut result {
        chain.sort_by_key(|c| c.chain_position.unwrap_or(0));
    }
    Ok(result)
}

/// Delete all checkpoints of one agent loop; returns the number removed.
pub async fn delete_for(ctx: &ApiContext, agent_loop_id: &str) -> ApiResult<u64> {
    let manager = state_manager(ctx);
    let checkpoints = manager
        .list_by_entity(agent_loop_id)
        .await
        .map_err(|e| ApiError::execution(format!("checkpoint lookup failed: {e}")))?;
    let mut removed = 0u64;
    for checkpoint in checkpoints {
        let deleted = manager
            .delete(&checkpoint.id)
            .await
            .map_err(|e| ApiError::execution(format!("checkpoint delete failed: {e}")))?;
        if deleted {
            removed += 1;
        }
    }
    Ok(removed)
}

/// Delete one checkpoint of one agent loop: the checkpoint must exist, belong
/// to the agent-loop domain and be owned by the given loop. Returns whether a
/// row was removed.
pub async fn delete_single(
    ctx: &ApiContext,
    agent_loop_id: &str,
    checkpoint_id: &str,
) -> ApiResult<bool> {
    let checkpoint = crate::checkpoint::record::get_checkpoint(&ctx.storage, checkpoint_id).await?;
    if checkpoint.entity_type
        != crate::entity::execution::ExecutionDomain::AgentLoop.checkpoint_entity_type()
    {
        return Err(ApiError::Validation(format!(
            "checkpoint [{checkpoint_id}] belongs to {}, not {}; use the {} checkpoint endpoint",
            checkpoint.entity_type,
            crate::entity::execution::ExecutionDomain::AgentLoop.checkpoint_entity_type(),
            checkpoint.entity_type
        )));
    }
    if checkpoint.entity_id != agent_loop_id {
        return Err(ApiError::Validation(format!(
            "checkpoint {checkpoint_id} does not belong to agent loop {agent_loop_id}"
        )));
    }
    crate::checkpoint::record::delete_checkpoint(&ctx.storage, checkpoint_id).await
}

/// Statistics over the checkpoints of one agent loop (or all agent loops
/// when the id is `None`).
pub async fn statistics(
    ctx: &ApiContext,
    agent_loop_id: Option<&str>,
) -> ApiResult<AgentCheckpointStatistics> {
    statistics_in(ctx, agent_loop_id, None).await
}

/// Checkpoint statistics scoped to one directory: `Some` keeps checkpoints
/// whose loop is stamped with that directory, `None` keeps checkpoints of
/// unowned loops. Unknown loops fail closed under a scope and count as
/// unowned without one, matching execution listing.
pub async fn statistics_in(
    ctx: &ApiContext,
    agent_loop_id: Option<&str>,
    directory: Option<&str>,
) -> ApiResult<AgentCheckpointStatistics> {
    let all = match agent_loop_id {
        Some(id) => list(ctx, id).await?,
        None => global_checkpoints(ctx).await?,
    };
    let mut checkpoints = all;
    if agent_loop_id.is_none() {
        let mut kept = Vec::with_capacity(checkpoints.len());
        for checkpoint in checkpoints {
            let owner = super::agent_execution::execution_owner(ctx, &checkpoint.entity_id)
                .await?
                .flatten();
            let visible = match (directory, owner.as_deref()) {
                (Some(want), Some(have)) => wf_common::workspace::same_directory(have, want),
                (Some(_), None) => false,
                (None, _) => owner.is_none(),
            };
            if visible {
                kept.push(checkpoint);
            }
        }
        checkpoints = kept;
    }
    let mut stats = AgentCheckpointStatistics {
        total: checkpoints.len(),
        ..AgentCheckpointStatistics::default()
    };
    let mut blob_total = 0u64;
    for checkpoint in &checkpoints {
        let type_name = match checkpoint.checkpoint_type {
            CheckpointType::Full => "full",
            CheckpointType::Delta => "delta",
        };
        *stats.by_type.entry(type_name.to_string()).or_insert(0) += 1;
        if matches!(
            checkpoint.status,
            CheckpointStatus::Active | CheckpointStatus::Completed
        ) {
            stats.active += 1;
        }
        if let Some(size) = checkpoint.blob_size {
            blob_total += size;
        }
    }
    if stats.total > 0 {
        stats.avg_blob_size = Some(blob_total / stats.total as u64);
    }
    Ok(stats)
}

/// Every agent loop checkpoint in the shared store, oldest first.
async fn global_checkpoints(ctx: &ApiContext) -> ApiResult<Vec<Checkpoint>> {
    use wf_storage::domain::store::{QueryFilter, Store};

    let filter = QueryFilter::new().with_field("entityType", "agent_loop");
    let entries = ctx
        .checkpoint_store
        .list(Some(&filter))
        .await
        .map_err(|e| ApiError::execution(format!("checkpoint lookup failed: {e}")))?;
    let mut checkpoints: Vec<Checkpoint> = entries
        .iter()
        .filter_map(|(id, meta)| {
            let entity_id = meta
                .get("entityId")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            match wf_checkpoint::parse_storage_metadata(id, entity_id, meta) {
                Ok(parsed) => Some(parsed),
                Err(e) => {
                    tracing::warn!(checkpoint_id = %id, error = %e, "skipping corrupt checkpoint metadata");
                    None
                }
            }
        })
        .filter(|checkpoint| checkpoint.entity_type == "agent_loop")
        .collect();
    checkpoints.sort_by(|a, b| (a.timestamp, &a.id).cmp(&(b.timestamp, &b.id)));
    Ok(checkpoints)
}

/// Parse a checkpoint status string onto the live execution status contract.
/// Unknown values are a validation failure, never a silent default.
fn parse_checkpoint_status(
    status: &str,
) -> ApiResult<wf_execution_shared::types::execution_entity::ExecutionStatus> {
    use wf_execution_shared::types::execution_entity::ExecutionStatus as S;
    match status.trim().to_ascii_lowercase().as_str() {
        "created" => Ok(S::Created),
        "running" => Ok(S::Running),
        "paused" => Ok(S::Paused),
        "stopped" => Ok(S::Stopped),
        "completed" => Ok(S::Completed),
        "failed" => Ok(S::Failed),
        "cancelled" => Ok(S::Cancelled),
        "timeout" => Ok(S::Timeout),
        _ => Err(ApiError::Validation(format!(
            "checkpoint carries unrecognized status '{status}'"
        ))),
    }
}

/// Latest non-seed checkpoint id for forking or transfer without copying
/// product storage. Seed marks are skipped so a fresh loop without real
/// progress reports missing instead of forking an empty seed.
pub async fn latest_restorable_checkpoint_id(
    ctx: &ApiContext,
    agent_loop_id: &str,
) -> ApiResult<String> {
    let mut all = state_manager(ctx)
        .list_by_entity(agent_loop_id)
        .await
        .map_err(|e| ApiError::execution(format!("checkpoint lookup failed: {e}")))?;
    all.retain(|meta| !wf_checkpoint::coordinator::base::is_seed_marked(&meta.custom_fields));
    all.into_iter()
        .max_by(|a, b| (a.timestamp, &a.id).cmp(&(b.timestamp, &b.id)))
        .map(|meta| meta.id)
        .ok_or_else(|| ApiError::ExecutionNotFound {
            id: agent_loop_id.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;

    fn make_ctx() -> Arc<ApiContext> {
        let mut ctx = ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        );
        ctx =
            ctx.with_checkpoint_store(Arc::new(wf_storage::backend::StorageBackend::new_memory()));
        Arc::new(ctx)
    }

    #[tokio::test]
    async fn create_list_and_statistics() {
        let ctx = make_ctx();

        let cp1 = create(&ctx, "loop-c", Some("initial".into()))
            .await
            .unwrap();
        assert_eq!(cp1.entity_type, "agent_loop");
        assert_eq!(cp1.entity_id, "loop-c");
        assert_eq!(cp1.checkpoint_type, CheckpointType::Full);
        assert_eq!(cp1.chain_position, Some(0));
        assert!(cp1.blob_size.is_some());

        // The coordinator links the chain and picks the storage type: the
        // second checkpoint is a delta of the first.
        let cp2 = create(&ctx, "loop-c", None).await.unwrap();
        assert_eq!(cp2.checkpoint_type, CheckpointType::Full);
        // No live loop means the seed snapshot is identical, so the repeat
        // creation merges back into the latest checkpoint: same row, and the
        // chain holds a single checkpoint.
        assert_eq!(cp2.id, cp1.id);

        let list = list(&ctx, "loop-c").await.unwrap();
        assert_eq!(list.len(), 1);
        // Newest first.
        assert_eq!(list[0].id, cp2.id);

        let chains = chain(&ctx, "loop-c").await.unwrap();
        assert_eq!(chains.len(), 1);
        assert_eq!(chains[0].len(), 1);

        let stats = statistics(&ctx, Some("loop-c")).await.unwrap();
        assert_eq!(stats.total, 1);
        assert_eq!(stats.active, 1);
        assert_eq!(stats.by_type.get("full"), Some(&1));
        assert!(stats.avg_blob_size.is_some());

        let global = statistics(&ctx, None).await.unwrap();
        assert_eq!(global.total, 1);
    }

    #[tokio::test]
    async fn duplicate_manual_create_merges_back_into_latest() {
        let ctx = make_ctx();

        let cp1 = create(&ctx, "loop-m", Some("first".into())).await.unwrap();
        assert_eq!(cp1.checkpoint_type, CheckpointType::Full);

        // Same seed, no new description: the identical row is returned and
        // no new row is persisted.
        let cp2 = create(&ctx, "loop-m", None).await.unwrap();
        assert_eq!(cp2.id, cp1.id);
        assert_eq!(list(&ctx, "loop-m").await.unwrap().len(), 1);

        // Same seed, new description: written back onto the latest row.
        let cp3 = create(&ctx, "loop-m", Some("second".into())).await.unwrap();
        assert_eq!(cp3.id, cp1.id);
        let stored = cp3
            .custom_fields
            .as_ref()
            .and_then(|fields| fields.get("description"))
            .and_then(|v| v.as_str());
        assert_eq!(stored, Some("second"));
        assert_eq!(list(&ctx, "loop-m").await.unwrap().len(), 1);

        // A missing description never clears an existing one.
        let cp4 = create(&ctx, "loop-m", None).await.unwrap();
        assert_eq!(cp4.id, cp1.id);
        let stored = cp4
            .custom_fields
            .as_ref()
            .and_then(|fields| fields.get("description"))
            .and_then(|v| v.as_str());
        assert_eq!(stored, Some("second"));
    }

    #[tokio::test]
    async fn restore_validates_ownership() {
        let ctx = make_ctx();
        let cp = create(&ctx, "loop-r", None).await.unwrap();

        // Seed rows without a live entity carry the explicit marker and
        // restore rejects them with a rebuild hint instead of replaying
        // missing loop config.
        let err = restore(&ctx, "loop-r", &cp.id).await.unwrap_err();
        match err {
            ApiError::Validation(reason) => assert!(
                reason.contains("seed") || reason.contains("not restorable"),
                "seed rejection carries an explicit reason: {reason}"
            ),
            other => panic!("seed restore must reject with validation, got {other:?}"),
        }

        // A checkpoint of another loop is rejected.
        let other = create(&ctx, "loop-other", None).await.unwrap();
        let err = restore(&ctx, "loop-r", &other.id).await.unwrap_err();
        assert!(matches!(err, ApiError::Validation(_)));

        // Unknown checkpoint id is not found.
        let err = restore(&ctx, "loop-r", "missing").await.unwrap_err();
        assert!(matches!(err, ApiError::NotFound { .. }));
    }

    #[tokio::test]
    async fn manual_create_rejects_ephemeral_without_live_entity() {
        let ctx = make_ctx();
        // No live entity: the persisted execution record still carries the
        // forced ephemeral mark, so manual creation must be rejected and
        // the checkpoint chain stays empty.
        let loop_config = wf_types::agent_execution::AgentLoopConfig {
            definition_version: None,
            agent_id: wf_types::Id::from("agent-1"),
            model: "mock".to_string(),
            generation: None,
            file_scope: None,
            max_iterations: None,
            max_execution_time: None,
            hooks: Vec::new(),
            available_tool_names: None,
            initial_tool_names: Vec::new(),
            discoverable_tool_names: Vec::new(),
            enable_general_tool: None,
            activated_tool_names: Vec::new(),
            hidden_tool_names: Vec::new(),
            tool_call_protocol: None,
            token_limit: None,
            token_warning_threshold: None,
            enable_token_tracking: None,
            general_description: None,
            discoverable_metadata_block: None,
            history_normalization: false,
            context_schema: None,
            context_strict: None,
            temporary_mode: Some(wf_types::agent_execution::TemporaryMode::Ephemeral),
            checkpoint_message_interval: None,
            compaction_engine: None,
            compaction_engine_config: None,
            dynamic_context: None,
        };
        let record = wf_types::AgentExecution {
            definition_version: None,
            id: wf_types::Id::from("loop-eph"),
            definition_id: wf_types::Id::from("agent-1"),
            execution_type: wf_types::execution::ExecutionType::Agent,
            status: wf_types::ExecutionStatus::Completed,
            current_iteration: 1,
            tool_call_count: 0,
            iteration_history: None,
            started_at: wf_common::now(),
            completed_at: None,
            error: None,
            context: None,
            loop_config: Some(loop_config),
            permanently_failed_tools: None,
            hierarchy: None,
            rerun_of: None,

            directory: None,
        };
        ctx.storage.agent_execution.save(&record).await.unwrap();
        let err = create(&ctx, "loop-eph", None).await.unwrap_err();
        assert!(matches!(err, ApiError::Validation(_)));
        assert!(list(&ctx, "loop-eph").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn delete_for_removes_checkpoints() {
        let ctx = make_ctx();
        create(&ctx, "loop-d", None).await.unwrap();
        // Identical repeat merges back: a single row exists to remove.
        create(&ctx, "loop-d", None).await.unwrap();
        create(&ctx, "other", None).await.unwrap();

        let removed = delete_for(&ctx, "loop-d").await.unwrap();
        assert_eq!(removed, 1);
        assert!(list(&ctx, "loop-d").await.unwrap().is_empty());
        assert_eq!(list(&ctx, "other").await.unwrap().len(), 1);
    }
}
