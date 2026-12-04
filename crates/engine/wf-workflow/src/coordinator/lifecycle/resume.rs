use std::collections::HashMap;

use wf_tools::callback::WorkflowOutput;

use crate::coordinator::WorkflowCoordinator;
use crate::error::WorkflowResult;

use super::params::ResumeWorkflowParams;
use super::WorkflowLifecycleCoordinator;

impl WorkflowLifecycleCoordinator {
    /// Shared wiring for both resume entry points: restore the newest
    /// checkpoint snapshot and rebuild the coordinator over it. Returns the
    /// coordinator ready to `execute`, plus the restored snapshot id.
    pub(super) async fn build_resumed_coordinator(
        &self,
        execution_id: &str,
        params: ResumeWorkflowParams,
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
        self.build_resumed_coordinator_from_checkpoint(&metadata.id, params)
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
        params: ResumeWorkflowParams,
    ) -> WorkflowResult<(WorkflowCoordinator, String)> {
        self.build_resumed_coordinator_from_checkpoint_with_fork(checkpoint_id, params, None)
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
        params: ResumeWorkflowParams,
    ) -> WorkflowResult<WorkflowOutput> {
        let (mut coordinator, snapshot_execution_id) =
            self.build_resumed_coordinator(execution_id, params).await?;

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
        params: ResumeWorkflowParams,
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
        crate::variable::validate_patch_types(&patch, params.variables.as_deref())
            .map_err(crate::error::WorkflowError::VariableError)?;
        // Collect the patched names before the patch map is consumed by
        // the variable injection below; the resume event names variables
        // but never their values.
        let mut patched: Vec<String> = patch.keys().cloned().collect();
        patched.sort();
        let workflow_id = params.workflow_id.clone();
        let (mut coordinator, snapshot_execution_id) =
            self.build_resumed_coordinator(execution_id, params).await?;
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

    /// Resume a policy-paused execution, optionally carrying a resume
    /// payload. The payload injects a variable patch before continuing
    /// per the original navigation rules; illegal payloads reject the
    /// resume and the run stays parked. A policy wait already credited
    /// through the approval-wait clock is landed here so the parked wait
    /// never consumes the wall-clock budget. Empty payloads keep the
    /// ordinary resume behavior.
    pub async fn resume_workflow_with_policy_payload(
        &self,
        execution_id: &str,
        params: ResumeWorkflowParams,
        patch: HashMap<String, serde_json::Value>,
    ) -> WorkflowResult<WorkflowOutput> {
        crate::policy_pause::validate_policy_patch_size(&patch)
            .map_err(crate::error::WorkflowError::VariableError)?;
        crate::variable::validate_patch_types(&patch, params.variables.as_deref())
            .map_err(crate::error::WorkflowError::VariableError)?;
        let workflow_id = params.workflow_id.clone();
        let (mut coordinator, snapshot_execution_id) =
            self.build_resumed_coordinator(execution_id, params).await?;
        crate::execution_budgets::end_approval_wait(&coordinator.ctx.variables);
        for (name, value) in &patch {
            coordinator
                .ctx
                .variables
                .insert(name.clone(), value.clone());
        }
        let mut patched: Vec<String> = patch.keys().cloned().collect();
        patched.sort();
        // Keep the option-derived gate when this lifecycle carries none: the
        // resumed coordinator already armed what the stored record declared.
        if self.policy_pause.is_some() {
            coordinator = coordinator.with_policy_pause(self.policy_pause.clone());
        }
        // One-shot release for the checkpointed node: without this the
        // re-armed gate would pause again on the same node and the patch
        // would never advance. Later visits re-arm normally.
        if let Some(current) = coordinator.current_node_id.clone() {
            coordinator = coordinator.with_policy_pause_bypass(current);
        }
        if let Some(ref bus) = self.event_bus {
            let mut metadata = wf_types::Metadata::new();
            metadata.insert(
                "node_id".to_string(),
                coordinator
                    .current_node_id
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
                r#type: wf_types::events::EventType::WorkflowExecutionResumed,
                timestamp: wf_common::now(),
                event_name: None,
                workflow_id: Some(workflow_id.clone()),
                execution_id: Some(snapshot_execution_id.clone()),
                agent_loop_id: None,
                metadata: Some(metadata),
            };
            if let Err(e) = bus.publish_logged(event, "workflow-policy-resumed") {
                tracing::warn!(
                    execution_id = %snapshot_execution_id,
                    error = ?e,
                    "policy-resumed event publish failed; execution continues"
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
        params: ResumeWorkflowParams,
    ) -> WorkflowResult<WorkflowOutput> {
        let (mut coordinator, snapshot_execution_id) = self
            .build_resumed_coordinator_from_checkpoint(checkpoint_id, params)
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
        params: ResumeWorkflowParams,
    ) -> WorkflowResult<WorkflowOutput> {
        self.resume_workflow(execution_id, params).await
    }
}
