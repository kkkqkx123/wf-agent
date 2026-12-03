//! Time-travel facade: read-only state views, paged history, and
//! patch-and-fork continuation. The snapshot format and the storage backend
//! are untouched; all three entries reuse the existing checkpoint restore
//! and resume machinery. Forks always derive a new execution id so the
//! source chain stays append-only.

use std::collections::HashMap;
use std::sync::Arc;

use wf_tools::callback::WorkflowOutput;

use wf_execution_shared::context::ExecutorContext;
use wf_execution_shared::hooks::types::HookDefinition;
use wf_types::node::StaticNodeType;
use wf_types::workflow_execution::WorkflowGraphStructure;

use crate::coordinator::WorkflowCoordinator;
use crate::entity::WorkflowExecutionEntity;
use crate::error::{WorkflowError, WorkflowResult};
use crate::handler::NodeHandler;

use super::WorkflowLifecycleCoordinator;

/// Cap for a fork patch payload (serialized JSON bytes). Fork patches ride
/// the operator channel, never storage, so oversized payloads are rejected
/// instead of truncated.
pub const MAX_FORK_PATCH_BYTES: usize = 65536;

/// Budget policy for a forked execution. `InheritRemaining` continues under
/// the source run's remaining wall-clock budget (the historical behavior);
/// `Fresh` replaces the supplied totals and restarts the wall-clock from
/// zero, while any dimension left as `None` keeps the inherited total and
/// the inherited remainder. Positive values only when supplied.
#[derive(Debug, Clone)]
pub enum ForkBudgetPolicy {
    InheritRemaining,
    Fresh {
        max_execution_time_ms: Option<u64>,
        node_timeout_ms: Option<u64>,
    },
}

impl ForkBudgetPolicy {
    fn label(&self) -> &'static str {
        match self {
            ForkBudgetPolicy::InheritRemaining => "inherit_remaining",
            ForkBudgetPolicy::Fresh { .. } => "fresh",
        }
    }
}

/// Read-only projection of one checkpoint: business state only, no
/// internal audit key names.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TimeTravelView {
    pub checkpoint_id: String,
    pub execution_id: String,
    pub status: String,
    pub current_node_id: Option<String>,
    pub completed_node_ids: Vec<String>,
    pub variables: HashMap<String, serde_json::Value>,
    pub input: Option<serde_json::Value>,
    pub output: Option<serde_json::Value>,
}

/// One history row: metadata only, never a full snapshot.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TimeTravelHistoryEntry {
    pub checkpoint_id: String,
    pub status: String,
    pub timestamp: i64,
    pub previous_checkpoint_id: Option<String>,
    pub chain_position: Option<u32>,
}

/// Fork instruction: the new execution id, a validated business variable
/// patch applied on top of the source snapshot, and the budget policy
/// the forked run continues under.
pub struct TimeTravelFork {
    pub new_execution_id: wf_types::Id,
    pub patch: HashMap<String, serde_json::Value>,
    pub budget: ForkBudgetPolicy,
}

impl WorkflowLifecycleCoordinator {
    /// Read-only view of one checkpoint. Terminal snapshots are viewable;
    /// viewing never mutates the chain.
    pub async fn inspect_checkpoint(&self, checkpoint_id: &str) -> WorkflowResult<TimeTravelView> {
        use wf_checkpoint::coordinator::workflow::WorkflowCheckpointCoordinator;
        use wf_checkpoint::coordinator::CheckpointCoordinator;

        let mut cp_coordinator = WorkflowCheckpointCoordinator::new(
            wf_checkpoint::WorkflowCheckpointStateManager::new(self.store.clone()),
        );
        if let Some(ref manager) = self.file_checkpoint_manager {
            cp_coordinator = cp_coordinator.with_file_checkpoint_manager(manager.clone());
        }
        let restored = cp_coordinator.restore(checkpoint_id).await.map_err(|e| {
            WorkflowError::CoordinatorError(format!("checkpoint inspect failed: {e}"))
        })?;
        let snapshot = restored.snapshot;
        let completed_node_ids = snapshot
            .node_results
            .as_ref()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        // Business state only: engine-owned `__` keys never leave the
        // read-only projection.
        let variables = snapshot
            .variable_state
            .variables
            .iter()
            .filter(|(name, _)| !wf_execution_shared::context::is_internal_variable(name))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        Ok(TimeTravelView {
            checkpoint_id: checkpoint_id.to_string(),
            execution_id: snapshot.execution_id.clone(),
            status: snapshot.status.clone(),
            current_node_id: snapshot.current_node_id.clone(),
            completed_node_ids,
            variables,
            input: snapshot.input.clone(),
            output: snapshot.output.clone(),
        })
    }

    /// Paged checkpoint history for one execution. Metadata only, newest
    /// first as stored; callers page explicitly to avoid pulling full
    /// snapshots over the wire.
    pub async fn list_checkpoint_history(
        &self,
        execution_id: &str,
        offset: u64,
        limit: u64,
    ) -> WorkflowResult<Vec<TimeTravelHistoryEntry>> {
        use wf_checkpoint::CheckpointStateManager;

        let manager = wf_checkpoint::WorkflowCheckpointStateManager::new(self.store.clone());
        let rows = manager
            .list_by_entity_paged(execution_id, offset, limit)
            .await
            .map_err(|e| {
                WorkflowError::CoordinatorError(format!("checkpoint history failed: {e}"))
            })?;
        Ok(rows
            .into_iter()
            .map(|row| TimeTravelHistoryEntry {
                checkpoint_id: row.id.clone(),
                // Canonical snake_case wire form, matching the snapshot
                // status strings the read-only view carries (never
                // `Debug` PascalCase).
                status: match row.status {
                    wf_types::checkpoint::CheckpointStatus::Active => "active".to_string(),
                    wf_types::checkpoint::CheckpointStatus::Completed => "completed".to_string(),
                    wf_types::checkpoint::CheckpointStatus::Expired => "expired".to_string(),
                    wf_types::checkpoint::CheckpointStatus::Corrupted => "corrupted".to_string(),
                },
                timestamp: row.timestamp,
                previous_checkpoint_id: row.previous_checkpoint_id.clone(),
                chain_position: row.chain_position,
            })
            .collect())
    }

    /// Continue from a historical checkpoint as a new execution: the source
    /// snapshot is restored read-only, the patch (business variables only)
    /// is applied on top, and the run continues under a fresh execution id
    /// with the requested budget policy. Terminal snapshots stay rejected;
    /// the source chain is never rewritten.
    #[allow(clippy::too_many_arguments)]
    pub async fn fork_from_checkpoint(
        &self,
        checkpoint_id: &str,
        workflow_id: wf_types::Id,
        graph: WorkflowGraphStructure,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
        tool_registry: Arc<wf_tools::registry::ToolRegistry>,
        hooks: Vec<HookDefinition>,
        variables: Option<Vec<wf_types::workflow_execution::VariableDefinition>>,
        patch: HashMap<String, serde_json::Value>,
        budget: ForkBudgetPolicy,
    ) -> WorkflowResult<WorkflowOutput> {
        for name in patch.keys() {
            crate::entity::validate_injection_variable_name(name)
                .map_err(WorkflowError::VariableError)?;
        }
        let patch_bytes = serde_json::to_vec(&patch).map(|b| b.len()).unwrap_or(0);
        if patch_bytes > MAX_FORK_PATCH_BYTES {
            return Err(WorkflowError::VariableError(format!(
                "fork patch payload ({patch_bytes} bytes) exceeds the {MAX_FORK_PATCH_BYTES} byte cap"
            )));
        }
        // Declared types gate the values, mirroring the debug resume path:
        // a patch contradicting a declaration fails before any write lands.
        crate::variable::validate_patch_types(&patch, variables.as_deref())
            .map_err(WorkflowError::VariableError)?;
        if let ForkBudgetPolicy::Fresh {
            max_execution_time_ms,
            node_timeout_ms,
        } = &budget
        {
            for (dimension, value) in [
                ("max_execution_time_ms", *max_execution_time_ms),
                ("node_timeout_ms", *node_timeout_ms),
            ] {
                if value == Some(0) {
                    return Err(WorkflowError::VariableError(format!(
                        "fork budget dimension '{dimension}' must be positive when supplied"
                    )));
                }
            }
        }
        let fork = TimeTravelFork {
            new_execution_id: wf_common::generate_id(),
            patch,
            budget,
        };
        let (mut coordinator, new_execution_id) = self
            .build_resumed_coordinator_from_checkpoint_with_fork(
                checkpoint_id,
                workflow_id,
                graph,
                handlers,
                tool_registry,
                hooks,
                variables,
                Some((fork, checkpoint_id.to_string())),
            )
            .await?;

        let result = coordinator.execute().await;
        match result {
            Ok(output) => Ok(WorkflowOutput {
                execution_id: wf_types::Id::from(new_execution_id),
                result: output,
            }),
            Err(e) => Err(e),
        }
    }
}

/// Shared rebuild used by plain resume and fork. In fork mode the execution
/// identity is the new id (fresh chain), the patch lands on the restored
/// variables, and the source checkpoint is audited on the new entity.
impl WorkflowLifecycleCoordinator {
    pub(super) async fn build_resumed_coordinator_from_checkpoint_with_fork(
        &self,
        checkpoint_id: &str,
        workflow_id: wf_types::Id,
        graph: WorkflowGraphStructure,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
        tool_registry: Arc<wf_tools::registry::ToolRegistry>,
        hooks: Vec<HookDefinition>,
        variables: Option<Vec<wf_types::workflow_execution::VariableDefinition>>,
        fork: Option<(TimeTravelFork, String)>,
    ) -> WorkflowResult<(WorkflowCoordinator, String)> {
        use wf_checkpoint::coordinator::workflow::WorkflowCheckpointCoordinator;
        use wf_checkpoint::coordinator::CheckpointCoordinator;

        let mut cp_coordinator = WorkflowCheckpointCoordinator::new(
            wf_checkpoint::WorkflowCheckpointStateManager::new(self.store.clone()),
        );
        if let Some(ref manager) = self.file_checkpoint_manager {
            cp_coordinator = cp_coordinator.with_file_checkpoint_manager(manager.clone());
        }

        let restored = cp_coordinator.restore(checkpoint_id).await.map_err(|e| {
            WorkflowError::CoordinatorError(format!("checkpoint restore failed: {e}"))
        })?;
        let snapshot = restored.snapshot;
        {
            use std::str::FromStr;
            use wf_types::execution::status::ExecutionStatus as PersistedStatus;
            let status = PersistedStatus::from_str(&snapshot.status).map_err(|e| {
                WorkflowError::CoordinatorError(format!(
                    "checkpoint {checkpoint_id} carries unrecognized status '{}': {e}",
                    snapshot.status
                ))
            })?;
            use PersistedStatus as S;
            if matches!(
                status,
                S::Completed | S::Failed | S::Cancelled | S::Stopped | S::Timeout
            ) {
                return Err(WorkflowError::StateTransitionError(format!(
                    "checkpoint {checkpoint_id} records terminal status '{}': \
                     resume only continues a live run, start a new execution to re-drive it",
                    snapshot.status
                )));
            }
        }

        let execution_id = match fork {
            Some((ref fork, _)) => fork.new_execution_id.clone(),
            None => wf_types::Id::from(snapshot.execution_id.clone()),
        };
        let mut entity = WorkflowExecutionEntity::new(execution_id.clone(), workflow_id.clone());
        if let Some(hierarchy) = snapshot.hierarchy.as_ref() {
            let manager = wf_core::hierarchy::ExecutionHierarchyManager::restore(
                entity.id().clone(),
                wf_types::execution::ExecutionType::Workflow,
                hierarchy,
                wf_types::execution::ExecutionType::Workflow,
            );
            entity = entity.with_hierarchy_manager(manager);
        }
        {
            let mut state = entity.state.write().await;
            state.start()?;
            for node_id in snapshot
                .node_results
                .as_ref()
                .map(|m| m.keys())
                .into_iter()
                .flatten()
            {
                state.mark_node_completed(node_id.clone());
            }
            if let Some(suspend) = snapshot.error_suspend.clone() {
                state.set_error_suspend(Some(suspend));
            }
            if let Some((ref fork, ref source_checkpoint_id)) = fork {
                state.record_interruption(serde_json::json!({
                    "type": "forked_from_checkpoint",
                    "source_checkpoint_id": source_checkpoint_id,
                    "source_execution_id": snapshot.execution_id,
                    "budget": fork.budget.label(),
                }));
            }
        }

        let mut options = crate::execution_budgets::continuation_options(
            &snapshot.execution_id,
            snapshot.execution_config.as_ref(),
        )?;
        options.input = snapshot.variable_state.variables.get("input").cloned();
        // A fresh fork budget replaces the supplied totals; the wall-clock
        // restarts only when a new wall-clock total arrives, otherwise the
        // inherited remainder keeps running. Unsupplied dimensions stay
        // inherited in both total and remainder.
        let mut elapsed_ms =
            crate::execution_budgets::snapshot_elapsed_ms(snapshot.execution_config.as_ref());
        if let Some((ref fork, _)) = fork {
            if let ForkBudgetPolicy::Fresh {
                max_execution_time_ms,
                node_timeout_ms,
            } = &fork.budget
            {
                if let Some(total) = max_execution_time_ms {
                    options.max_execution_time = Some(*total);
                    elapsed_ms = 0;
                }
                if let Some(timeout) = node_timeout_ms {
                    options.node_timeout = Some(*timeout);
                }
            }
        }
        let mut ctx = ExecutorContext::new(
            execution_id.clone(),
            workflow_id,
            self.event_bus.clone(),
            tool_registry,
            options,
        );
        ctx.variables = entity.variables().clone();
        for (name, value) in &snapshot.variable_state.variables {
            ctx.variables.insert(name.clone(), value.clone());
        }
        if let Some((ref fork, _)) = fork {
            for (name, value) in &fork.patch {
                ctx.variables.insert(name.clone(), value.clone());
            }
        }
        // Declared merge strategies ride the resumed execution like a fresh
        // start; unknown names fail before any node runs. Forks accept the
        // same declarations so the forked run merges like its source.
        if let Some(ref declarations) = variables {
            let strategies = crate::variable::merge_strategies_from_declarations(declarations)
                .map_err(crate::error::WorkflowError::VariableError)?;
            if !strategies.is_empty() {
                ctx = ctx.with_merge_strategies(std::sync::Arc::new(strategies));
            }
        }
        ctx.variables.insert(
            crate::execution_budgets::ELAPSED_VAR.to_string(),
            serde_json::Value::from(elapsed_ms),
        );
        if let Some(ref bus) = self.signal_bus {
            ctx = ctx.with_signal_bus(bus.clone());
        }
        if let Some(ref metrics) = self.metrics {
            ctx = ctx.with_metrics(metrics.clone());
        }
        if let Some(ref registry) = self.hook_handler_registry {
            ctx = ctx.with_hook_handler_registry(registry.clone());
        }

        let checkpoints_enabled = ctx.options.enable_checkpoints.unwrap_or(true);

        let mut coordinator = WorkflowCoordinator::new(ctx, graph, handlers)?
            .with_entity(entity)
            .with_hooks(hooks);
        coordinator.resume_from(&snapshot);
        coordinator.restore_suspended_error_branch().await;

        if checkpoints_enabled {
            if let Some(ref strategy) = self.checkpoint_strategy {
                let mut cp = crate::checkpoint::WorkflowCheckpointIntegration::new(
                    self.store.clone(),
                    strategy.clone(),
                );
                if let Some(ref manager) = self.file_checkpoint_manager {
                    cp = cp.with_file_checkpoint_manager(manager.clone());
                }
                if let Some(ref registry) = self.trigger_state_registry {
                    cp = cp.with_trigger_state_registry(registry.clone());
                }
                if let Some(ref bus) = self.checkpoint_event_bus {
                    cp = cp.with_event_bus(bus.clone());
                }
                if let Some(ref core_bus) = self.event_bus {
                    cp = cp.with_core_event_bus(core_bus.clone());
                }
                if let Some(ref bus) = self.checkpoint_execution_events {
                    cp = cp.with_execution_event_bus(bus.clone());
                }
                coordinator = coordinator.with_checkpoint(cp);
            }
        }

        Ok((coordinator, execution_id.to_string()))
    }
}
