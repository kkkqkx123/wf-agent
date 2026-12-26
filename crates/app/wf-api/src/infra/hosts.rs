//! Typed host views over the application composition root.
//!
//! `ApiContext` owns the long-lived handles. These views borrow it and
//! centralize the mapping from host handles to each capability's execution
//! context, so an engine never depends on the app facade and every entry
//! point wires shared facilities the same way.

use std::sync::Arc;

use serde_json::Value;
use wf_agent::coordinator::lifecycle::AgentLoopCoordinator;
use wf_execution_shared::context::ExecutorContext;
use wf_types::enums::MiddlewarePhase;
use wf_types::execution::RetryPolicy;
use wf_types::workflow_execution::{WorkflowExecutionOptions, WorkflowGraphStructure};
use wf_workflow::entity::WorkflowExecutionEntity;
use wf_workflow::WorkflowCoordinator;

use crate::infra::context::ApiContext;

/// Host capabilities used to assemble an agent loop coordinator.
pub struct AgentHost<'a> {
    ctx: &'a ApiContext,
}

impl<'a> AgentHost<'a> {
    pub(crate) fn new(ctx: &'a ApiContext) -> Self {
        Self { ctx }
    }

    /// Build the coordinator with every shared host facility already wired.
    /// Per-run options (directory, approval, parentage) stay with the caller.
    pub fn coordinator(&self) -> AgentLoopCoordinator {
        self.coordinator_with_directory(None)
    }

    fn coordinator_with_directory(&self, directory: Option<&str>) -> AgentLoopCoordinator {
        let ctx = self.ctx;
        let mut coordinator = AgentLoopCoordinator::with_store(
            ctx.llm_gateway.clone(),
            ctx.tool_registry.clone(),
            ctx.checkpoint_store.clone(),
        )
        .with_event_bus(ctx.event_bus.clone())
        .with_entity_registry(ctx.agent_loops.clone())
        .with_state_manager(ctx.state_manager.clone());
        if let Some(metrics) = &ctx.metrics {
            coordinator = coordinator.with_metrics(metrics.clone());
        }
        if let Some(registry) = &ctx.hook_handler_registry {
            coordinator = coordinator.with_hook_handler_registry(registry.clone());
        }
        if let Some(bus) = &ctx.signal_bus {
            coordinator = coordinator.with_signal_bus(bus.clone());
        }
        let manager = directory
            .map(std::path::Path::new)
            .and_then(|dir| ctx.file_checkpoint_manager_for_directory(dir))
            .or_else(|| ctx.file_checkpoint_manager().cloned());
        if let Some(manager) = manager {
            coordinator = coordinator.with_file_checkpoint_manager(manager);
        }
        coordinator
    }

    /// Build the coordinator for one run: host facilities plus per-run
    /// directory and approval. Caller-supplied approval wins; otherwise the
    /// host-default interaction wiring applies when an execution id is known.
    pub fn coordinator_for(
        &self,
        directory: Option<String>,
        approval_options: Option<wf_types::tool::approval::ToolApprovalOptions>,
        approval_handler: Option<Arc<dyn wf_agent::approval::ToolApprovalHandler>>,
        execution_id: Option<&str>,
    ) -> AgentLoopCoordinator {
        let mut coordinator = self
            .coordinator_with_directory(directory.as_deref())
            .with_directory(directory);
        if let Some(options) = approval_options.clone() {
            coordinator = coordinator.with_approval_options(options);
        }
        if let Some(handler) = approval_handler.clone() {
            coordinator = coordinator.with_approval_handler(handler);
        }
        if approval_options.is_none() || approval_handler.is_none() {
            if let Some(execution_id) = execution_id {
                if let Some(wiring) = crate::workflow::tool_approval_handler::host_tool_approval(
                    self.ctx,
                    execution_id,
                ) {
                    if approval_options.is_none() {
                        coordinator = coordinator.with_approval_options(wiring.options);
                    }
                    if approval_handler.is_none() {
                        coordinator = coordinator.with_approval_handler(wiring.handler);
                    }
                }
            }
        }
        coordinator
    }
}

/// Host capabilities used to assemble a workflow execution context.
pub struct WorkflowHost<'a> {
    ctx: &'a ApiContext,
}

impl<'a> WorkflowHost<'a> {
    pub(crate) fn new(ctx: &'a ApiContext) -> Self {
        Self { ctx }
    }

    /// Apply the shared facilities to one per-run execution context.
    /// Retry policy, hierarchy, variables, approval and checkpoints remain
    /// the caller's concern because they belong to one execution, not the host.
    pub fn wire(&self, mut exec_ctx: ExecutorContext) -> ExecutorContext {
        let ctx = self.ctx;
        exec_ctx = exec_ctx.with_resource_registries(ctx.registries.clone());
        if let Some(metrics) = &ctx.metrics {
            metrics
                .workflow()
                .record_execution_start(exec_ctx.workflow_id.as_str());
            exec_ctx = exec_ctx.with_metrics(metrics.clone());
        }
        if let Some(registry) = &ctx.hook_handler_registry {
            exec_ctx = exec_ctx.with_hook_handler_registry(registry.clone());
        }
        if let Some(bus) = &ctx.signal_bus {
            exec_ctx = exec_ctx.with_signal_bus(bus.clone());
        }
        exec_ctx
    }

    /// Build one per-run executor context: host facilities plus the entity
    /// parts (hierarchy, variables) and the host-default tool approval.
    /// Retry policy and options stay caller-supplied because they differ per
    /// entry (fresh run vs resume).
    pub fn executor_context(
        &self,
        entity: &WorkflowExecutionEntity,
        options: WorkflowExecutionOptions,
        retry_policy: Option<RetryPolicy>,
    ) -> ExecutorContext {
        let ctx = self.ctx;
        let mut exec_ctx = ExecutorContext::new(
            entity.id().clone(),
            entity.workflow_id().clone(),
            Some(ctx.event_bus.clone()),
            ctx.tool_registry.clone(),
            options,
        )
        .with_retry_policy(retry_policy);
        exec_ctx = exec_ctx.with_hierarchy_manager(entity.hierarchy_manager());
        exec_ctx.variables = entity.variables().clone();
        exec_ctx = self.wire(exec_ctx);
        // Workflow prompt-update asks share the direct path's
        // persisted confirmation flow (one record shape, one event,
        // one timeout rule); the config snapshot carries the
        // compression knobs into node contexts.
        if let Some(config) = ctx.prompt_update.clone() {
            exec_ctx = exec_ctx.with_prompt_update_config(config);
        }
        exec_ctx = exec_ctx.with_prompt_update_handler(Some(Arc::new(
            crate::agent::composition::PersistedPromptUpdateHandler::new(ctx),
        )));
        if exec_ctx.tool_approval_handler.is_none() && exec_ctx.tool_approval_options.is_none() {
            if let Some(wiring) = crate::workflow::tool_approval_handler::host_tool_approval(
                ctx,
                entity.id().as_str(),
            ) {
                exec_ctx.tool_approval_options = Some(wiring.options);
                exec_ctx.tool_approval_handler = Some(wiring.handler);
            }
        }
        exec_ctx
    }

    /// Build the coordinator with every shared host facility already wired.
    /// Definition hooks stay caller-supplied because fresh runs carry them
    /// while resume re-drives without re-attaching; checkpoints stay with the
    /// caller because the enable flag is per-run.
    pub fn coordinator(
        &self,
        exec_ctx: ExecutorContext,
        graph: WorkflowGraphStructure,
        entity: &Arc<WorkflowExecutionEntity>,
    ) -> crate::infra::error::ApiResult<WorkflowCoordinator> {
        let ctx = self.ctx;
        let coordinator = WorkflowCoordinator::new(exec_ctx, graph, ctx.handlers())?
            .with_plugin_handlers(ctx.plugin_handlers())
            .with_entity_arc(entity.clone())
            .with_state_manager(ctx.state_manager.clone());
        Ok(coordinator)
    }

    /// Rewrite the workflow input through the `before-workflow-execution`
    /// point. A plugin failure leaves the input untouched.
    pub async fn rewrite_input(&self, entity: &WorkflowExecutionEntity, input: &Value) -> Value {
        let body = serde_json::json!({
            "execution_id": entity.id().as_str(),
            "workflow_id": entity.workflow_id().as_str(),
            "input": input,
        });
        let envelope = wf_execution_shared::middleware::MiddlewareEnvelope::new(
            MiddlewarePhase::BeforeWorkflowExecution,
            wf_execution_shared::middleware::MiddlewarePurpose::SingleShot,
            body,
        );
        let run = self.ctx.middleware_chain().run(envelope).await;
        if !run.applied {
            return input.clone();
        }
        run.body
            .get("input")
            .cloned()
            .unwrap_or_else(|| input.clone())
    }

    /// Rewrite the workflow output through the `after-workflow-execution`
    /// point. The terminal state is settled before this runs.
    pub async fn rewrite_output(&self, entity: &WorkflowExecutionEntity, output: &Value) -> Value {
        let body = serde_json::json!({
            "execution_id": entity.id().as_str(),
            "workflow_id": entity.workflow_id().as_str(),
            "output": output,
        });
        let envelope = wf_execution_shared::middleware::MiddlewareEnvelope::new(
            MiddlewarePhase::AfterWorkflowExecution,
            wf_execution_shared::middleware::MiddlewarePurpose::SingleShot,
            body,
        );
        let run = self.ctx.middleware_chain().run(envelope).await;
        if !run.applied {
            return output.clone();
        }
        run.body
            .get("output")
            .cloned()
            .unwrap_or_else(|| output.clone())
    }
}
