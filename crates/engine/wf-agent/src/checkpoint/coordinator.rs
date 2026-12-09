use std::collections::HashMap;
use std::sync::Arc;

use wf_checkpoint::coordinator::agent::{AgentCheckpointCoordinator, ProgressCoords};
use wf_checkpoint::coordinator::base::{
    check_manual_gate, check_predecessor_unchanged, duplicate_gate_matched, gate_latest_or_report,
    is_lifecycle_trigger, stamp_description,
};
use wf_checkpoint::coordinator::CheckpointCoordinator;
use wf_checkpoint::event::CheckpointEventBus;
use wf_checkpoint::CheckpointError;
use wf_checkpoint::{
    AgentCheckpointStateManager, CheckpointStateManager, ExecutionEventBus, PROGRESS_COORD_KEYS,
};
use wf_execution_shared::types::execution_entity::ExecutionStatus;
use wf_storage::backend::StorageBackend;
use wf_types::checkpoint::agent::{AgentStateSnapshot, VariableSnapshot};
use wf_types::checkpoint::CheckpointTiming;
use wf_types::execution::ExecutionEvent;
use wf_types::message::Message;
use wf_types::Id;

use crate::entity::AgentLoopEntity;
use crate::state::{AgentLoopStateSnapshot, CachedToolResult, IterationRecord, ToolDiscoveryState};

/// Runtime reconstruction of a checkpointed agent loop, produced by
/// [`AgentCheckpointIntegration::restore_entity`] and consumed by
/// branch resume. The conversation state is authoritative: history, sequence
/// coordinates, read projection, estimation ledger and cost tracker come
/// back together so the branch continues exactly where the source stood.
pub struct RestoredAgentLoop {
    pub agent_loop_id: Id,
    pub state: AgentLoopStateSnapshot,
    pub conversation: wf_execution_shared::conversation_session::ConversationState,
    /// Checkpoint id this restoration was built from, recorded as branch
    /// lineage on the new execution.
    pub source_checkpoint_id: String,
    /// Hierarchy the source execution stood in when the snapshot was taken.
    /// `None` for childless roots (which record no hierarchy) and legacy
    /// snapshots; branch resume rebuilds the source manager from this so a
    /// branch links correctly even when the source is gone from the live
    /// registry (e.g. after a crash-restart).
    pub lineage: Option<wf_types::execution::ExecutionHierarchy>,
    /// Declarative loop configuration captured at checkpoint time. `None`
    /// for checkpoints written before the migration; auto-resume must reject
    /// those explicitly instead of backfilling defaults.
    pub loop_config: Option<wf_types::agent_execution::AgentLoopConfig>,
}

/// How a restored checkpoint may be used. `Branch` continues under a fresh
/// execution id (default, audit-friendly); `Replay` is read-only;
/// `InPlace` continues under the source execution id (task-stable id,
/// opt-in; the caller must ensure the source execution is terminal/paused
/// so two writers never share one id).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreMode {
    Branch,
    Replay,
    InPlace,
}

impl RestoredAgentLoop {
    /// Rebuild the source execution's hierarchy manager from the checkpoint
    /// lineage. A snapshot without hierarchy decodes to a root manager for
    /// the source id (childless roots record none, legacy snapshots predate
    /// it). The rebuilt handle is structural lineage only: the source is
    /// gone, so no live abort signal travels with it.
    pub fn restored_source_manager(&self) -> Arc<wf_core::hierarchy::ExecutionHierarchyManager> {
        use wf_types::execution::ExecutionType;
        match self.lineage.as_ref() {
            Some(hierarchy) => wf_core::hierarchy::ExecutionHierarchyManager::restore(
                self.agent_loop_id.clone(),
                ExecutionType::Agent,
                hierarchy,
                ExecutionType::Agent,
            ),
            None => Arc::new(wf_core::hierarchy::ExecutionHierarchyManager::new(
                self.agent_loop_id.clone(),
                ExecutionType::Agent,
            )),
        }
    }
}

pub struct AgentCheckpointIntegration {
    inner: AgentCheckpointCoordinator,
    store: Arc<StorageBackend>,
    execution_events: Option<ExecutionEventBus>,
    strategy: crate::checkpoint::strategy::AgentCheckpointStrategy,
    file_scope: Option<wf_checkpoint::ResolvedFileScope>,
}

impl AgentCheckpointIntegration {
    pub fn new(store: Arc<StorageBackend>) -> Self {
        let state_manager = AgentCheckpointStateManager::new(store.clone());
        let coordinator = AgentCheckpointCoordinator::new(state_manager);
        Self {
            inner: coordinator,
            store,
            execution_events: None,
            strategy: crate::checkpoint::strategy::AgentCheckpointStrategy::every_iteration(),
            file_scope: None,
        }
    }

    pub fn with_event_bus(mut self, bus: CheckpointEventBus) -> Self {
        self.inner = self.inner.with_event_bus(bus);
        self
    }

    /// Register the execution event bus; `state_changed` events are published
    /// after every checkpoint creation.
    pub fn with_execution_event_bus(mut self, bus: ExecutionEventBus) -> Self {
        self.execution_events = Some(bus);
        self
    }

    /// Attach the file checkpoint manager: the latest file checkpoint of the
    /// entity is restored after a checkpoint restore (best-effort).
    pub fn with_file_checkpoint_manager(
        mut self,
        manager: wf_checkpoint::FileCheckpointManager,
    ) -> Self {
        self.inner = self.inner.with_file_checkpoint_manager(manager);
        self
    }

    pub fn file_checkpoint_manager(&self) -> Option<wf_checkpoint::FileCheckpointManager> {
        self.inner.file_checkpoint_manager().cloned()
    }

    pub fn with_strategy(
        mut self,
        strategy: crate::checkpoint::strategy::AgentCheckpointStrategy,
    ) -> Self {
        let retention = strategy.retention_config().cloned();
        let content = Some(strategy.content_config().clone());
        let placeholder =
            AgentCheckpointCoordinator::new(AgentCheckpointStateManager::new(self.store.clone()));
        let inner = std::mem::replace(&mut self.inner, placeholder);
        self.inner = inner.apply_domain_storage(retention, content, None);
        self.strategy = strategy;
        self
    }

    /// Storage master switch mirrored from the inner storage copy. Hot
    /// manual entries order this before the domain switch.
    pub fn storage_master_enabled(&self) -> bool {
        use wf_checkpoint::coordinator::CheckpointCoordinator;
        self.inner.storage_master_enabled()
    }

    /// Domain switch for manual gating.
    pub fn domain_enabled(&self) -> bool {
        self.strategy.is_enabled()
    }

    /// Resolved file scope for scope-aware projection. Callers holding a
    /// parsed scope pass it here for the complete projection form;
    /// otherwise the simplified form applies. Scope parse failures reject
    /// upstream and never degrade to the simplified form here.
    pub fn with_file_scope(mut self, scope: Option<wf_checkpoint::ResolvedFileScope>) -> Self {
        self.file_scope = scope;
        self
    }

    fn should_checkpoint(&self, trigger: &CheckpointTiming, iteration: u32) -> bool {
        use crate::checkpoint::strategy::AgentCheckpointTiming;
        let timing = match trigger {
            CheckpointTiming::BeforeExecute => AgentCheckpointTiming::BeforeIteration,
            CheckpointTiming::AfterExecute => AgentCheckpointTiming::AfterIteration,
            CheckpointTiming::OnError => AgentCheckpointTiming::OnIterationError,
            CheckpointTiming::Manual => AgentCheckpointTiming::OnAgentStart,
            CheckpointTiming::OnComplete => AgentCheckpointTiming::OnAgentEnd,
            CheckpointTiming::OnPause => AgentCheckpointTiming::OnAgentPause,
            CheckpointTiming::OnCancel => AgentCheckpointTiming::OnAgentCancel,
            CheckpointTiming::OnTimeout => AgentCheckpointTiming::OnAgentTimeout,
            CheckpointTiming::ToolBefore => AgentCheckpointTiming::BeforeTool,
            CheckpointTiming::ToolAfter => AgentCheckpointTiming::AfterTool,
            CheckpointTiming::BeforeCompression => AgentCheckpointTiming::BeforeCompression,
            CheckpointTiming::AfterCompression => AgentCheckpointTiming::AfterCompression,
            CheckpointTiming::Interval => AgentCheckpointTiming::MessageInterval,
            _ => return true,
        };
        self.strategy.should_checkpoint(&timing, iteration)
    }

    /// Strategy-gated checkpoint creation. Iteration and tool boundary
    /// checkpoints go through here so cadence configuration applies instead
    /// of being bypassed by direct persistence.
    pub async fn create_checkpoint_gated(
        &self,
        entity: &AgentLoopEntity,
        trigger: CheckpointTiming,
        description: Option<String>,
    ) -> Result<bool, CheckpointError> {
        let iteration = entity.state.read().await.current_iteration();
        if !self.should_checkpoint(&trigger, iteration) {
            return Ok(false);
        }
        // Boxed so the whole checkpoint-creation state machine (snapshot,
        // serialize, persist) is heap-allocated rather than inlined into the
        // iteration executor's frame. This call runs on every boundary
        // checkpoint, deep inside the nested-execution stack.
        Box::pin(self.create_checkpoint(entity, trigger, description)).await?;
        Ok(true)
    }

    /// Hook opt-in checkpoint: a hook definition carried
    /// `create_checkpoint`, so the checkpoint ignores the per-trigger
    /// cadence but still honors the master and domain switches in fixed
    /// order. Failures only warn so the hook fire outcome never changes.
    /// Mirrors the workflow hook contract, so one hook forces a checkpoint
    /// independently of policy.
    pub async fn create_hook_checkpoint(
        &self,
        entity: &AgentLoopEntity,
        trigger: CheckpointTiming,
        description: Option<String>,
    ) {
        if self.manual_gate(false).is_err() {
            return;
        }
        if let Err(e) = self
            .create_checkpoint(entity, trigger.clone(), description)
            .await
        {
            if e.is_disk_full() {
                tracing::error!(
                    error = %e,
                    entity_id = %entity.id(),
                    trigger = ?trigger,
                    disk_full = true,
                    "hook-requested checkpoint failed: storage disk full"
                );
            } else {
                tracing::warn!(
                    error = %e,
                    entity_id = %entity.id(),
                    trigger = ?trigger,
                    "hook-requested checkpoint failed"
                );
            }
        }
    }

    /// Lifecycle checkpoint: honors the master and domain switches in fixed
    /// order but bypasses the per-trigger cadence, mirroring the workflow
    /// lifecycle contract. Start, completion, terminal and pause snapshots
    /// must not depend on the iteration cadence. Failures only warn so the
    /// lifecycle outcome never changes.
    pub async fn create_lifecycle_checkpoint(
        &self,
        entity: &AgentLoopEntity,
        trigger: CheckpointTiming,
        description: Option<String>,
    ) -> bool {
        if self.manual_gate(false).is_err() {
            return false;
        }
        if let Err(e) = self
            .create_checkpoint(entity, trigger.clone(), description)
            .await
        {
            tracing::error!(
                error = %e,
                entity_id = %entity.id(),
                trigger = ?trigger,
                disk_full = e.is_disk_full(),
                "lifecycle checkpoint failed"
            );
            return false;
        }
        true
    }

    pub fn store(&self) -> &Arc<StorageBackend> {
        &self.store
    }

    fn manual_gate(&self, ephemeral: bool) -> Result<(), CheckpointError> {
        check_manual_gate(
            ephemeral,
            self.storage_master_enabled(),
            self.domain_enabled(),
        )
        .map_err(|(reject, message)| match reject {
            wf_checkpoint::coordinator::base::ManualReject::Ephemeral => {
                CheckpointError::Validation {
                    reason: message.to_string(),
                }
            }
            _ => CheckpointError::Strategy(message.to_string()),
        })
    }

    /// Manual creation through the fixed privilege order (ephemeral, master,
    /// domain). Bypasses the trigger whitelist and cadence but never the
    /// two switches. Interface layers already reject ephemeral runs; the
    /// entity-derived ephemeral here keeps the order identical when called
    /// directly.
    pub async fn create_manual_checkpoint(
        &self,
        entity: &AgentLoopEntity,
        description: Option<String>,
    ) -> Result<String, CheckpointError> {
        let ephemeral = entity.effective_config().and_then(|c| c.temporary_mode)
            == Some(wf_types::agent_execution::TemporaryMode::Ephemeral);
        self.manual_gate(ephemeral)?;
        self.create_checkpoint(entity, CheckpointTiming::Manual, description)
            .await
    }

    pub async fn create_checkpoint(
        &self,
        entity: &AgentLoopEntity,
        trigger: CheckpointTiming,
        description: Option<String>,
    ) -> Result<String, CheckpointError> {
        // Progress gate over shared comparison: equal coordinates merge back
        // into the latest row before any snapshot build. Metadata read
        // failures report a `dedup_gate_read` event and proceed fail-open.
        if let Some(latest) = gate_latest_or_report(
            self.inner.state_manager(),
            entity.id().as_str(),
            self.inner.event_bus(),
        )
        .await
        {
            let current = Self::entity_progress_coords(entity).await;
            if duplicate_gate_matched(
                &latest.custom_fields,
                &current.as_fields(),
                PROGRESS_COORD_KEYS,
            ) {
                let reused = self
                    .inner
                    .reuse_duplicate(&latest, entity.id().as_str(), description.as_deref())
                    .await?;
                tracing::debug!(
                    entity_id = %entity.id(),
                    checkpoint_id = %reused,
                    trigger = ?trigger,
                    "duplicate checkpoint merged back into latest, no new row persisted"
                );
                return Ok(reused);
            }
        }
        let expected: Option<String> = self
            .inner
            .state_manager()
            .get_latest(entity.id().as_str())
            .await
            .ok()
            .flatten()
            .map(|m| m.id);
        // The snapshot and the checkpoint futures are large (the snapshot
        // embeds the whole conversation) and this runs at the bottom of a
        // deep nested-execution stack. The build and persist futures are
        // boxed so their state machines live on the heap instead of being
        // inlined into this frame.
        let build_once = |snapshot: AgentStateSnapshot| async {
            let ancestors: Vec<String> =
                entity.ancestors().iter().map(|id| id.to_string()).collect();
            let mut ctx = self
                .inner
                .prepare_with_hierarchy(
                    entity.id().as_str(),
                    trigger.clone(),
                    entity.parent_execution_id().as_deref(),
                    &ancestors,
                )
                .await?;
            stamp_description(&mut ctx, description.as_deref());
            Box::pin(self.inner.build(ctx, snapshot)).await
        };
        let snapshot = self.build_snapshot(entity).await;
        let mut checkpoint = build_once(snapshot).await?;
        if check_predecessor_unchanged(
            self.inner.state_manager(),
            entity.id().as_str(),
            expected.as_deref(),
        )
        .await
        .is_err()
        {
            // One rebuild against fresh progress: concurrent writers move
            // the chain head between assembly and persist. A rebuild
            // failure is reported loudly; it never falls back to the
            // latest id because that would mask lost progress.
            let snapshot = self.build_snapshot(entity).await;
            checkpoint = Box::pin(build_once(snapshot)).await?;
            if check_predecessor_unchanged(
                self.inner.state_manager(),
                entity.id().as_str(),
                expected.as_deref(),
            )
            .await
            .is_err()
            {
                return Err(CheckpointError::Coordinator(format!(
                    "concurrent checkpoint creation for '{}': chain head moved during assembly, retry the creation",
                    entity.id()
                )));
            }
        }
        Box::pin(self.inner.persist(&checkpoint, entity.id().as_str())).await?;
        let file_snapshot_status = self
            .inner
            .run_post_persist(
                &checkpoint.id,
                entity.id().as_str(),
                is_lifecycle_trigger(&trigger),
                self.file_scope.as_ref(),
            )
            .await;
        // Lifecycle boundaries are the durability points resume depends
        // on: when projection runs async, wait here so the returned id
        // never precedes its file association. Iteration boundaries keep
        // the deferred form and carry it in the creation event.
        if is_lifecycle_trigger(&trigger) {
            self.inner.wait_for_persistence().await;
        }

        if let Some(ref bus) = self.execution_events {
            let mut changes = serde_json::Map::new();
            changes.insert(
                "checkpointCreated".to_string(),
                serde_json::json!(checkpoint.id),
            );
            changes.insert(
                "trigger".to_string(),
                serde_json::json!(format!("{:?}", trigger)),
            );
            if let Some(d) = description {
                changes.insert("description".to_string(), serde_json::json!(d));
            }
            changes.insert(
                "fileSnapshot".to_string(),
                serde_json::json!(file_snapshot_status),
            );
            bus.publish(&ExecutionEvent::StateChanged(
                wf_types::execution::ExecutionStateChangedEvent {
                    execution_id: entity.id().to_string(),
                    timestamp: wf_common::now(),
                    previous_status: None,
                    new_status: entity.state.read().await.status().as_str().to_string(),
                    changes: Some(changes),
                },
            ));
        }

        Ok(checkpoint.id)
    }

    /// Create a pause checkpoint. Only fires while the entity state is
    /// `Paused`, so a paused loop is snapshotted once per pause episode; the
    /// snapshot then carries the paused status and the loop can be resumed
    /// from storage instead of only surviving in memory.
    pub async fn on_pause(&self, entity: &AgentLoopEntity) {
        if !entity.state.read().await.is_paused() {
            return;
        }
        self.create_lifecycle_checkpoint(entity, CheckpointTiming::OnPause, None)
            .await;
    }

    /// Restore a checkpointed agent loop into a branch-ready runtime state.
    /// The full conversation state (history, sequences, view, ledger,
    /// tracker) is rebuilt from the snapshot; legacy snapshots without
    /// sequences or tracking state are backfilled deterministically. Branch
    /// callers must start a new execution id; in-place callers reuse
    /// `agent_loop_id` via `RestoreMode::InPlace` (see lifecycle resume).
    pub async fn restore_entity(
        &self,
        checkpoint_id: &str,
    ) -> Result<RestoredAgentLoop, CheckpointError> {
        let entity = self.inner.restore(checkpoint_id).await?;
        let snapshot = entity.snapshot;
        Ok(RestoredAgentLoop {
            agent_loop_id: snapshot.agent_loop_id.clone(),
            state: Self::runtime_state_from_snapshot(&snapshot)?,
            conversation: Self::conversation_state_from_snapshot(&snapshot)?,
            source_checkpoint_id: checkpoint_id.to_string(),
            lineage: snapshot.hierarchy.clone(),
            loop_config: snapshot.loop_config.clone(),
        })
    }

    pub async fn restore_loop_config(
        &self,
        checkpoint_id: &str,
    ) -> Result<wf_types::agent_execution::AgentLoopConfig, CheckpointError> {
        let entity = self.inner.restore(checkpoint_id).await?;
        let snapshot = entity.snapshot;
        match snapshot.loop_config {
            Some(config) => {
                if config.model.is_empty() {
                    return Err(CheckpointError::Corrupted {
                        id: snapshot.agent_loop_id,
                        reason: "checkpoint loop_config has empty model".to_string(),
                    });
                }
                Ok(config)
            }
            None => Err(CheckpointError::Validation {
                reason: format!(
                    "checkpoint {} has no loop_config; auto-resume requires a checkpoint carrying the declarative loop configuration",
                    checkpoint_id
                ),
            }),
        }
    }

    /// Read-only prefix of the conversation through a sequence coordinate,
    /// for replay and timeline queries. Never mutates stored state.
    pub async fn preview_through_seq(
        &self,
        checkpoint_id: &str,
        target_seq: u64,
    ) -> Result<Vec<Message>, CheckpointError> {
        let restored = self.restore_entity(checkpoint_id).await?;
        let messages = restored.conversation.messages;
        let seqs = restored.conversation.seqs;
        let Some(pos) = seqs.iter().position(|s| *s == target_seq) else {
            return Err(CheckpointError::NotFound {
                id: format!("{checkpoint_id}:seq:{target_seq}"),
            });
        };
        Ok(messages[..=pos].to_vec())
    }

    /// Timeline of checkpoints for one execution, ordered by sequence end.
    /// Callers use the sequence intervals to pick a branch point.
    pub async fn timeline(
        &self,
        entity_id: &str,
    ) -> Result<Vec<crate::checkpoint::TimelineEntry>, CheckpointError> {
        let rows = self.inner.timeline(entity_id).await?;
        Ok(rows
            .into_iter()
            .map(|(checkpoint_id, seq_start, seq_end, trigger, timestamp)| {
                crate::checkpoint::TimelineEntry {
                    checkpoint_id,
                    seq_start,
                    seq_end,
                    trigger,
                    timestamp,
                }
            })
            .collect())
    }

    fn conversation_state_from_snapshot(
        snapshot: &AgentStateSnapshot,
    ) -> Result<wf_execution_shared::conversation_session::ConversationState, CheckpointError> {
        use wf_execution_shared::conversation_session::ConversationState;
        let messages = snapshot
            .conversation_snapshot
            .clone()
            .or_else(|| snapshot.messages.clone())
            .unwrap_or_default();
        let len = messages.len() as u64;
        let start = snapshot.message_seq_start.unwrap_or(0);
        let seqs: Vec<u64> = (start..start.saturating_add(len)).collect();
        let next_seq = snapshot
            .message_next_seq
            .unwrap_or(start.saturating_add(len));
        let ledger = snapshot.conversation_ledger.clone().unwrap_or_default();
        // A present-but-unparseable tracker is a corrupted checkpoint, not
        // an absent one: refuse the restore instead of silently losing
        // context-tracking continuity.
        let tracker = snapshot
            .conversation_tracker
            .clone()
            .map(|v| {
                serde_json::from_value(v).map_err(|e| CheckpointError::Corrupted {
                    id: snapshot.agent_loop_id.clone(),
                    reason: format!("checkpoint conversation_tracker unparseable: {e}"),
                })
            })
            .transpose()?;
        let mut compaction = snapshot.conversation_compaction.clone().unwrap_or_default();
        if !compaction.is_empty() {
            // Restored bookkeeping recomputes the hot estimate on next
            // read; thresholds persist with the window they derive from.
            compaction.dirty = true;
        }
        Ok(ConversationState {
            messages,
            seqs,
            next_seq,
            token_usage: 0,
            tracker,
            ledger,
            active_view: snapshot
                .conversation_view
                .clone()
                .unwrap_or(wf_types::message::MessageView::Full),
            compaction,
            anchors: snapshot.conversation_anchors.clone().unwrap_or_default(),
            auto_head: snapshot.conversation_auto_head.clone(),
        })
    }

    /// Translate a persisted `AgentStateSnapshot` into the runtime state
    /// snapshot. Only a corrupt status string fails the translation; the
    /// remaining fields backfill deterministically (see the per-field notes).
    /// `completed_tool_results` is rebuilt from the iteration trail: a tool
    /// call recorded as successful with an LLM call id is served from the
    /// cache on replay.
    fn runtime_state_from_snapshot(
        snapshot: &AgentStateSnapshot,
    ) -> Result<AgentLoopStateSnapshot, CheckpointError> {
        let iteration_history: Vec<IterationRecord> =
            parse_snapshot_records(snapshot.iteration_history.as_deref(), "iteration_record");

        let mut completed_tool_results = HashMap::new();
        for record in &iteration_history {
            for call in &record.tool_calls {
                if call.success {
                    if let Some(id) = &call.tool_call_id {
                        completed_tool_results.insert(
                            id.clone(),
                            CachedToolResult {
                                result: call.result.clone().unwrap_or(serde_json::Value::Null),
                                spill: call.spill.clone(),
                            },
                        );
                    }
                }
            }
        }

        Ok(AgentLoopStateSnapshot {
            authorization: snapshot.authorization.clone().unwrap_or_default(),
            status: parse_runtime_status(&snapshot.status)?,
            current_iteration: snapshot.current_iteration,
            tool_call_count: snapshot.tool_call_count,
            iteration_history,
            start_time: snapshot.started_at.unwrap_or(0),
            end_time: snapshot.completed_at,
            error: snapshot.error.clone(),
            error_records: parse_snapshot_records(
                snapshot.error_records.as_deref(),
                "error_record",
            ),
            retry_totals: snapshot.retry_totals.clone().unwrap_or_default(),
            variable_snapshots: snapshot
                .variable_snapshots
                .as_ref()
                .map(|vars| {
                    vars.iter()
                        .map(|(k, v)| (k.clone(), v.value.clone()))
                        .collect()
                })
                .unwrap_or_default(),
            tool_discovery: snapshot
                .tool_discovery_state
                .as_ref()
                .map(|v| {
                    serde_json::from_value::<ToolDiscoveryState>(v.clone()).map_err(|e| {
                        CheckpointError::Corrupted {
                            id: snapshot.agent_loop_id.clone(),
                            reason: format!("checkpoint tool_discovery_state unparseable: {e}"),
                        }
                    })
                })
                .transpose()?
                .unwrap_or_default(),
            pending_tool_calls: snapshot
                .pending_tool_call_ids
                .as_ref()
                .map(|ids| ids.iter().cloned().collect())
                .unwrap_or_default(),
            completed_tool_results,
            interruption_records: snapshot
                .interruption_records
                .as_deref()
                .map(|v| v.to_vec())
                .unwrap_or_default(),
            event_records: snapshot
                .event_records
                .as_deref()
                .map(|v| v.to_vec())
                .unwrap_or_default(),
            locked_tool_call_protocol: None,
            timeout_count: 0,
            permanently_failed_tools: snapshot
                .permanently_failed_tools
                .as_deref()
                .map(|tools| tools.iter().cloned().collect())
                .unwrap_or_default(),
            scope_violation_streak: 0,
        })
    }

    /// Agent loop end hook: apply the configured file-checkpoint approval
    /// policy (`auto` merges into a feature, `llm`/`manual` submit to the
    /// approval layer, `none` is a no-op). Best-effort: failures are logged,
    /// never propagated to the caller.
    pub fn on_agent_complete(&self, entity_id: &str) {
        if let Err(err) = self.inner.on_agent_complete(entity_id) {
            tracing::warn!(
                error = %err,
                entity_id = %entity_id,
                "file checkpoint approval policy failed at agent loop end"
            );
        }
    }

    /// Progress coordinates of the live entity, mirroring the coordinate
    /// fields `build_snapshot` captures so the comparison against stored
    /// metadata is exact. Lock guards are dropped before returning; the
    /// caller performs storage reads afterwards.
    async fn entity_progress_coords(entity: &AgentLoopEntity) -> ProgressCoords {
        let (iteration, tool_call_count, loop_status, pending_count) = {
            let state = entity.state.read().await;
            (
                state.current_iteration(),
                state.tool_call_count(),
                state.status().as_str().to_string(),
                state.pending_tool_calls().len() as u64,
            )
        };
        let (seq_start, seq_end, seq_next) = {
            let session = entity.conversation().read().await.snapshot_state();
            (
                session.seqs.first().copied(),
                session.seqs.last().copied(),
                Some(session.next_seq),
            )
        };
        ProgressCoords {
            seq_start,
            seq_end,
            seq_next,
            iteration: Some(iteration as u64),
            tool_call_count: Some(tool_call_count as u64),
            loop_status: Some(loop_status),
            pending_count: Some(pending_count),
        }
    }

    async fn entity_hierarchy(
        entity: &AgentLoopEntity,
    ) -> Option<wf_types::execution::ExecutionHierarchy> {
        use wf_execution_shared::types::execution_entity::ExecutionEntity;
        let manager = entity.hierarchy_manager();
        let parent = manager.parent();
        let ancestors = entity.get_ancestors();
        if parent.is_none() && ancestors.is_empty() && manager.fork_path().is_none() {
            return None;
        }
        Some(wf_types::execution::ExecutionHierarchy::new(
            entity.definition_id().clone(),
            entity.id().clone(),
            ancestors,
            parent.as_ref().map(|p| p.parent_type),
            Some(manager.root_execution_type()),
            manager.fork_path(),
        ))
    }

    async fn build_snapshot(&self, entity: &AgentLoopEntity) -> AgentStateSnapshot {
        let hierarchy = Self::entity_hierarchy(entity).await;
        let state = entity.state.read().await;
        let session = entity.conversation().read().await.snapshot_state();
        let (
            messages,
            conversation_view,
            seq_start,
            seq_end,
            next_seq,
            ledger,
            tracker,
            compaction,
            anchors,
            auto_head,
        ) = {
            let msgs = session.messages.clone();
            let view = session.active_view.clone();
            let seqs = session.seqs.clone();
            (
                if msgs.is_empty() { None } else { Some(msgs) },
                if view.is_full() { None } else { Some(view) },
                seqs.first().copied(),
                seqs.last().copied(),
                Some(session.next_seq),
                if session.ledger.is_empty() {
                    None
                } else {
                    Some(session.ledger.clone())
                },
                session
                    .tracker
                    .clone()
                    .and_then(|t| serde_json::to_value(t).ok()),
                if session.compaction.is_empty() {
                    None
                } else {
                    Some(session.compaction.clone())
                },
                if session.anchors.is_empty() {
                    None
                } else {
                    Some(session.anchors.clone())
                },
                session.auto_head.clone(),
            )
        };

        let vars: Option<std::collections::HashMap<String, VariableSnapshot>> = {
            let snapshots = state.variable_snapshots();
            if snapshots.is_empty() {
                None
            } else {
                Some(
                    snapshots
                        .iter()
                        .map(|(k, v)| {
                            (
                                k.clone(),
                                VariableSnapshot {
                                    value: v.clone(),
                                    r#type: "string".to_string(),
                                    size: None,
                                    updated: true,
                                    source: "agent_checkpoint".to_string(),
                                },
                            )
                        })
                        .collect(),
                )
            }
        };

        // Error / interruption / event records are restored by
        // `runtime_state_from_snapshot`, so they have to be captured here —
        // leaving them empty silently dropped them across a restore.
        let error_record_values: Vec<serde_json::Value> = state
            .error_records()
            .iter()
            .filter_map(|r| serde_json::to_value(r).ok())
            .collect();
        let interruption_records = state.interruption_records().to_vec();
        let event_records = state.event_records().to_vec();

        AgentStateSnapshot {
            authorization: Some(state.authorization().clone()),
            agent_loop_id: entity.id().to_string(),
            status: state.status().as_str().to_string(),
            current_iteration: state.current_iteration(),
            tool_call_count: state.tool_call_count(),
            conversation_snapshot: messages,
            conversation_view,
            message_seq_start: seq_start,
            message_seq_end: seq_end,
            message_next_seq: next_seq,
            conversation_ledger: ledger,
            conversation_tracker: tracker,
            conversation_compaction: compaction,
            conversation_anchors: anchors,
            conversation_auto_head: auto_head,
            tool_call_history: None,
            is_streaming: Some(state.is_streaming()),
            variable_snapshots: vars,
            error: state.error().map(String::from),
            started_at: Some(state.start_time()),
            completed_at: state.end_time(),
            error_records: if error_record_values.is_empty() {
                None
            } else {
                Some(error_record_values)
            },
            retry_totals: Some(state.retry_totals().clone()),
            interruption_records: if interruption_records.is_empty() {
                None
            } else {
                Some(interruption_records)
            },
            event_records: if event_records.is_empty() {
                None
            } else {
                Some(event_records)
            },
            // The runtime iteration trail (including `llm_calls`)
            // becomes part of the snapshot blob, so audit queries can fall
            // back to the checkpoint when the execution record was cleaned
            // up. Older snapshots simply lack the field.
            iteration_history: {
                let history = state.iteration_history();
                if history.is_empty() {
                    None
                } else {
                    Some(
                        history
                            .iter()
                            .map(serde_json::to_value)
                            .collect::<Result<Vec<_>, _>>()
                            .unwrap_or_default(),
                    )
                }
            },
            current_iteration_record: state
                .iteration_history()
                .last()
                .filter(|record| record.end_time.is_none())
                .and_then(|record| serde_json::to_value(record).ok()),
            stream_message: state.streaming_message_buffer().map(String::from),
            // persist the in-flight tool call ids — the only clue a
            // restore has about which calls were mid-execution at crash time.
            // Calls that completed are cached in `completed_tool_results` and
            // skip replay through the tool executor's idempotency check.
            pending_tool_call_ids: {
                let pending = state.pending_tool_calls();
                if pending.is_empty() {
                    None
                } else {
                    Some(pending.iter().cloned().collect())
                }
            },
            trigger_state: None,
            hierarchy,
            messages: None,
            tool_discovery_state: serde_json::to_value(state.tool_discovery()).ok(),
            permanently_failed_tools: {
                let tools = state.permanently_failed_tools();
                if tools.is_empty() {
                    None
                } else {
                    Some(tools)
                }
            },
            loop_config: {
                let mut config = entity.effective_config().cloned();
                // Snapshot the frozen engine selection so auto-resume rebuilds
                // the same instance (instance-level uniqueness across restore).
                let (engine, engine_config) = entity.compaction_engine_snapshot();
                if engine.is_some() || engine_config.is_some() {
                    if let Some(ref mut config) = config {
                        config.compaction_engine = engine;
                        config.compaction_engine_config = engine_config;
                    }
                }
                config
            },
        }
    }
}

/// Deserialize a persisted record array, logging every entry that fails to
/// parse so a partial restore is visible instead of silently shortened.
fn parse_snapshot_records<T>(values: Option<&[serde_json::Value]>, kind: &str) -> Vec<T>
where
    T: serde::de::DeserializeOwned,
{
    let Some(values) = values else {
        return Vec::new();
    };
    let mut records = Vec::with_capacity(values.len());
    for value in values {
        match serde_json::from_value::<T>(value.clone()) {
            Ok(record) => records.push(record),
            Err(e) => tracing::warn!(
                record = %kind,
                error = %e,
                "checkpoint snapshot record unparseable; dropped from restore"
            ),
        }
    }
    records
}

/// Parse the persisted status string (the serde form written by
/// `ExecutionStatus::as_str`) back into the runtime status.
///
/// An unrecognized status means a corrupt or foreign snapshot and aborts the
/// restore — data damage is never masked by a fallback. The recorded status
/// comes back verbatim, terminal included: re-driving a settled run is not a
/// restore concern, so the resume entry (`restore_checkpoint` in the
/// lifecycle module) rejects terminal snapshots explicitly while read-only
/// restore and preview keep the recorded audit value.
/// `Paused` / `Created` stay as-is: both may legally transition to `Running`
/// on start.
fn parse_runtime_status(status: &str) -> Result<ExecutionStatus, CheckpointError> {
    serde_json::from_value(serde_json::Value::String(status.to_string())).map_err(|e| {
        CheckpointError::Validation {
            reason: format!("unrecognized checkpoint status '{status}': {e}"),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::checkpoint::CheckpointTiming;
    use wf_types::Id;

    fn make_integration() -> AgentCheckpointIntegration {
        AgentCheckpointIntegration::new(Arc::new(StorageBackend::new_memory()))
    }

    #[test]
    fn unknown_status_aborts_translation() {
        let err = parse_runtime_status("not-a-status").expect_err("corrupt status must fail");
        let reason = match err {
            CheckpointError::Validation { reason } => reason,
            other => panic!("unexpected error kind: {other:?}"),
        };
        assert!(
            reason.contains("not-a-status") && reason.contains("unrecognized"),
            "the raw status and the parse failure must both reach the caller: {reason}"
        );
    }

    #[test]
    fn statuses_parse_verbatim() {
        assert_eq!(
            parse_runtime_status("Paused").expect("paused is restorable"),
            ExecutionStatus::Paused
        );
        assert_eq!(
            parse_runtime_status("Created").expect("created is restorable"),
            ExecutionStatus::Created
        );
        assert_eq!(
            parse_runtime_status("Running").expect("running is restorable"),
            ExecutionStatus::Running
        );
        // A recorded terminal status is kept, not rewritten to Running: the
        // resume entry rejects it explicitly instead of silently re-driving.
        assert_eq!(
            parse_runtime_status("Failed").expect("terminal parses verbatim"),
            ExecutionStatus::Failed
        );
    }

    fn make_entity(id: &str) -> AgentLoopEntity {
        AgentLoopEntity::new(Id::from(id.to_string()))
    }

    #[tokio::test]
    async fn repeat_no_progress_merges_into_single_row() {
        let integration = make_integration();
        let entity = make_entity("loop-dedup-live");
        let first = integration
            .create_checkpoint(&entity, CheckpointTiming::Manual, None)
            .await
            .unwrap();
        let second = integration
            .create_checkpoint(&entity, CheckpointTiming::Manual, None)
            .await
            .unwrap();
        assert_eq!(first, second);
        let count = integration
            .inner
            .state_manager()
            .count_by_entity("loop-dedup-live")
            .await
            .unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn pending_count_change_forces_new_row() {
        let integration = make_integration();
        let entity = make_entity("loop-pending");
        let first = integration
            .create_checkpoint(&entity, CheckpointTiming::Manual, None)
            .await
            .unwrap();
        entity.state.write().await.begin_tool_call("call-in-flight");
        let second = integration
            .create_checkpoint(&entity, CheckpointTiming::Manual, None)
            .await
            .unwrap();
        assert_ne!(first, second);
        let third = integration
            .create_checkpoint(&entity, CheckpointTiming::Manual, None)
            .await
            .unwrap();
        assert_eq!(second, third);
        let count = integration
            .inner
            .state_manager()
            .count_by_entity("loop-pending")
            .await
            .unwrap();
        assert_eq!(count, 2);
    }

    #[tokio::test]
    async fn live_create_returns_new_id_by_value() {
        let integration = make_integration();
        let entity = make_entity("loop-return-id");
        let first = integration
            .create_checkpoint(&entity, CheckpointTiming::Manual, Some("note".to_string()))
            .await
            .unwrap();
        let meta = integration
            .inner
            .state_manager()
            .load_metadata(&first)
            .await
            .unwrap()
            .expect("created checkpoint readable by id");
        assert_eq!(meta.id, first);
    }

    /// The cross-iteration retry tally travels with the snapshot, so a run
    /// restored from storage keeps the budget it already spent instead of
    /// starting over.
    #[tokio::test]
    async fn retry_budget_survives_checkpoint_restore() {
        let integration = make_integration();
        let entity = make_entity("loop-retry-tally");
        {
            let mut state = entity.state.write().await;
            state.record_retry(wf_types::errors::ErrorKind::Timeout);
            state.record_retry(wf_types::errors::ErrorKind::Timeout);
            state.record_retry(wf_types::errors::ErrorKind::Network);
        }
        let checkpoint_id = integration
            .create_checkpoint(&entity, CheckpointTiming::Manual, None)
            .await
            .expect("checkpoint created");

        let restored = integration
            .restore_entity(&checkpoint_id)
            .await
            .expect("checkpoint restores");
        assert_eq!(
            restored.state.retry_totals,
            HashMap::from([
                (wf_types::errors::ErrorKind::Timeout, 2),
                (wf_types::errors::ErrorKind::Network, 1),
            ]),
            "a restored run must not be handed a fresh retry budget"
        );
    }
}
