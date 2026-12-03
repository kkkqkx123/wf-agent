use std::collections::HashMap;
use std::sync::Arc;

use wf_tools::callback::WorkflowOutput;

use wf_execution_shared::hooks::types::HookDefinition;
use wf_types::node::StaticNodeType;
use wf_types::workflow_execution::WorkflowGraphStructure;

use crate::coordinator::WorkflowCoordinator;
use crate::error::WorkflowResult;
use crate::handler::NodeHandler;

use super::WorkflowLifecycleCoordinator;

impl WorkflowLifecycleCoordinator {
    /// Shared wiring for both resume entry points: restore the newest
    /// checkpoint snapshot and rebuild the coordinator over it. Returns the
    /// coordinator ready to `execute`, plus the restored snapshot id.
    pub(super) async fn build_resumed_coordinator(
        &self,
        execution_id: &str,
        workflow_id: wf_types::Id,
        graph: WorkflowGraphStructure,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
        tool_registry: Arc<wf_tools::registry::ToolRegistry>,
        hooks: Vec<HookDefinition>,
        variables: Option<Vec<wf_types::workflow_execution::VariableDefinition>>,
    ) -> WorkflowResult<(WorkflowCoordinator, String)> {
        use wf_checkpoint::{CheckpointStateManager, WorkflowCheckpointStateManager};

        let state_manager = WorkflowCheckpointStateManager::new(self.store.clone());
        let metadata = state_manager
            .get_latest(execution_id)
            .await
            .map_err(|e| {
                crate::error::WorkflowError::CoordinatorError(format!(
                    "checkpoint query failed: {}",
                    e
                ))
            })?
            .ok_or_else(|| {
                crate::error::WorkflowError::CoordinatorError(format!(
                    "no checkpoint found for execution {}",
                    execution_id
                ))
            })?;
        self.build_resumed_coordinator_from_checkpoint(
            &metadata.id,
            workflow_id,
            graph,
            handlers,
            tool_registry,
            hooks,
            variables,
        )
        .await
    }

    /// Rebuild a coordinator from an explicit checkpoint id, so callers can
    /// resume a historical point rather than only the newest row. Terminal
    /// snapshots stay rejected; continuation otherwise mirrors the newest
    /// path, including budget inheritance and error-suspend rebuild.
    /// Shares the time-travel rebuild (plain mode, no fork).
    pub(super) async fn build_resumed_coordinator_from_checkpoint(
        &self,
        checkpoint_id: &str,
        workflow_id: wf_types::Id,
        graph: WorkflowGraphStructure,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
        tool_registry: Arc<wf_tools::registry::ToolRegistry>,
        hooks: Vec<HookDefinition>,
        variables: Option<Vec<wf_types::workflow_execution::VariableDefinition>>,
    ) -> WorkflowResult<(WorkflowCoordinator, String)> {
        self.build_resumed_coordinator_from_checkpoint_with_fork(
            checkpoint_id,
            workflow_id,
            graph,
            handlers,
            tool_registry,
            hooks,
            variables,
            None,
        )
        .await
    }

    /// Resume a workflow execution from its latest checkpoint.
    ///
    /// Loads the newest snapshot for `execution_id`, rebuilds the entity,
    /// variables and node outputs, then continues from the checkpointed
    /// node. Completed nodes are skipped by the coordinator.
    pub async fn resume_workflow(
        &self,
        execution_id: &str,
        workflow_id: wf_types::Id,
        graph: WorkflowGraphStructure,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
        tool_registry: Arc<wf_tools::registry::ToolRegistry>,
        hooks: Vec<HookDefinition>,
        variables: Option<Vec<wf_types::workflow_execution::VariableDefinition>>,
    ) -> WorkflowResult<WorkflowOutput> {
        let (mut coordinator, snapshot_execution_id) = self
            .build_resumed_coordinator(
                execution_id,
                workflow_id,
                graph,
                handlers,
                tool_registry,
                hooks,
                variables,
            )
            .await?;

        let result = coordinator.execute().await;
        match result {
            Ok(output) => Ok(WorkflowOutput {
                execution_id: wf_types::Id::from(snapshot_execution_id),
                result: output,
            }),
            Err(e) => Err(e),
        }
    }

    /// Resume a debug-paused execution, injecting a variable patch before
    /// continuing. Patch names follow the injection boundary (top-level
    /// only, no internal or reserved names) and the payload is size-capped;
    /// illegal patches fail the resume instead of writing silently. The
    /// satisfied before-breakpoint is dropped one-shot so the paused node
    /// executes; the lifecycle coordinator's remaining breakpoints stay
    /// armed for the rest of the run.
    pub async fn resume_workflow_with_variable_patch(
        &self,
        execution_id: &str,
        workflow_id: wf_types::Id,
        graph: WorkflowGraphStructure,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
        tool_registry: Arc<wf_tools::registry::ToolRegistry>,
        hooks: Vec<HookDefinition>,
        variables: Option<Vec<wf_types::workflow_execution::VariableDefinition>>,
        patch: HashMap<String, serde_json::Value>,
    ) -> WorkflowResult<WorkflowOutput> {
        for name in patch.keys() {
            crate::entity::validate_injection_variable_name(name)
                .map_err(crate::error::WorkflowError::VariableError)?;
        }
        let patch_bytes = serde_json::to_vec(&patch).map(|b| b.len()).unwrap_or(0);
        if patch_bytes > crate::debug::MAX_DEBUG_PATCH_BYTES {
            return Err(crate::error::WorkflowError::VariableError(format!(
                "debug patch payload ({} bytes) exceeds the {} byte cap",
                patch_bytes,
                crate::debug::MAX_DEBUG_PATCH_BYTES,
            )));
        }
        // Declared types gate the values: a patch contradicting a
        // declaration fails before any write lands.
        crate::variable::validate_patch_types(&patch, variables.as_deref())
            .map_err(crate::error::WorkflowError::VariableError)?;
        // Collect the patched names before the patch map is consumed by
        // the variable injection below; the resume event names variables
        // but never their values.
        let mut patched: Vec<String> = patch.keys().cloned().collect();
        patched.sort();
        let (mut coordinator, snapshot_execution_id) = self
            .build_resumed_coordinator(
                execution_id,
                workflow_id.clone(),
                graph,
                handlers,
                tool_registry,
                hooks,
                variables,
            )
            .await?;
        for (name, value) in patch {
            coordinator.ctx.variables.insert(name, value);
        }
        let current = coordinator.current_node_id.clone();
        let breakpoints = crate::debug::without_resumed_before(
            self.debug_breakpoints.clone(),
            current.as_deref(),
        );
        coordinator = coordinator.with_debug_breakpoints(breakpoints);

        // Announce the debug continuation for subscribers; the payload
        // names the patched variables but never their values.
        if let Some(ref bus) = self.event_bus {
            let mut metadata = wf_types::Metadata::new();
            metadata.insert(
                "node_id".to_string(),
                current
                    .clone()
                    .map(serde_json::Value::from)
                    .unwrap_or(serde_json::Value::Null),
            );
            metadata.insert(
                "patched_variables".to_string(),
                serde_json::Value::from(patched),
            );
            let event = wf_types::events::BaseEvent {
                id: wf_types::Id::new(),
                r#type: wf_types::events::EventType::WorkflowDebugResumed,
                timestamp: wf_common::now(),
                event_name: None,
                workflow_id: Some(workflow_id.clone()),
                execution_id: Some(snapshot_execution_id.clone()),
                agent_loop_id: None,
                metadata: Some(metadata),
            };
            if let Err(e) = bus.publish_logged(event, "workflow-debug-resumed") {
                tracing::warn!(
                    execution_id = %snapshot_execution_id,
                    error = ?e,
                    "debug-resumed event publish failed; execution continues"
                );
            }
        }

        let result = coordinator.execute().await;
        match result {
            Ok(output) => Ok(WorkflowOutput {
                execution_id: wf_types::Id::from(snapshot_execution_id),
                result: output,
            }),
            Err(e) => Err(e),
        }
    }

    /// Resume from an explicit checkpoint id, so historical points can branch
    /// without first becoming the newest row. Shares the newest-path rebuild
    /// and terminal rejection; completed nodes still skip on continue.
    pub async fn resume_workflow_from_checkpoint(
        &self,
        checkpoint_id: &str,
        workflow_id: wf_types::Id,
        graph: WorkflowGraphStructure,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
        tool_registry: Arc<wf_tools::registry::ToolRegistry>,
        hooks: Vec<HookDefinition>,
        variables: Option<Vec<wf_types::workflow_execution::VariableDefinition>>,
    ) -> WorkflowResult<WorkflowOutput> {
        let (mut coordinator, snapshot_execution_id) = self
            .build_resumed_coordinator_from_checkpoint(
                checkpoint_id,
                workflow_id,
                graph,
                handlers,
                tool_registry,
                hooks,
                variables,
            )
            .await?;

        let result = coordinator.execute().await;
        match result {
            Ok(output) => Ok(WorkflowOutput {
                execution_id: wf_types::Id::from(snapshot_execution_id),
                result: output,
            }),
            Err(e) => Err(e),
        }
    }

    /// External recovery entry for an execution parked at an error suspend
    /// point. Recovery continues from the checkpointed branch target (the
    /// failed node itself never re-runs); callers needing a re-run resend
    /// the execution explicitly. This is the trigger and management plane's
    /// handle for suspended error branches, reusing the standard checkpoint
    /// resume channel.
    pub async fn resume_suspended_error_branch(
        &self,
        execution_id: &str,
        workflow_id: wf_types::Id,
        graph: WorkflowGraphStructure,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
        tool_registry: Arc<wf_tools::registry::ToolRegistry>,
        hooks: Vec<HookDefinition>,
        variables: Option<Vec<wf_types::workflow_execution::VariableDefinition>>,
    ) -> WorkflowResult<WorkflowOutput> {
        self.resume_workflow(
            execution_id,
            workflow_id,
            graph,
            handlers,
            tool_registry,
            hooks,
            variables,
        )
        .await
    }
}
