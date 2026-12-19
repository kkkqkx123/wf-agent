use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use wf_core::EventBus;
use wf_execution_shared::context::{ExecutorContext, NodeExecutionContext, NodeExecutionResult};
use wf_tools::registry::ToolRegistry;
use wf_types::events::{BaseEvent, EventType};
use wf_types::node::StaticNodeType;
use wf_types::workflow_execution::{WorkflowExecutionOptions, WorkflowGraphStructure};

use crate::coordinator::WorkflowCoordinator;
use crate::entity::WorkflowExecutionEntity;
use crate::error::{WorkflowError, WorkflowResult};
use crate::handler::NodeHandler;
use wf_execution_shared::types::execution_entity::ExecutionEntity;

/// RAII cascade fuse around a child execution's await: if the parent
/// abandons this future early (node timeout, outer cancellation), dropping
/// the guard cancels the child entity's token so child work that shares the
/// signal observes the abandonment instead of outliving the SUBGRAPH node.
/// Disarmed once the child settles on its own.
struct ChildCancelOnDrop {
    token: tokio_util::sync::CancellationToken,
    settled: bool,
}

impl Drop for ChildCancelOnDrop {
    fn drop(&mut self) {
        if !self.settled {
            self.token.cancel();
        }
    }
}

pub struct SubgraphHandler;

#[async_trait]
impl NodeHandler for SubgraphHandler {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::Subgraph
    }

    async fn execute(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
        self.execute_inner(ctx).await.map_err(Into::into)
    }
}

impl SubgraphHandler {
    async fn execute_inner(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> WorkflowResult<NodeExecutionResult> {
        let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
        let subgraph_id = config
            .get("subgraph_id")
            .or_else(|| config.get("embed_id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());

        let subgraph: WorkflowGraphStructure = match subgraph_id {
            Some(id) => crate::registry::lookup_graph(id).ok_or_else(|| {
                WorkflowError::SubgraphError(format!("Subgraph '{}' is not registered", id))
            })?,
            None => {
                return Err(WorkflowError::SubgraphError(
                    "SUBGRAPH node requires a subgraph_id (or embed_id) config".to_string(),
                ))
            }
        };

        execute_subgraph(ctx, config, subgraph).await
    }
}

/// Whether the SUBGRAPH node ignores a child failure and continues the
/// parent instead of propagating it. Explicit opt-in only; absent or any
/// other value keeps the fail-fast propagation.
fn ignore_child_error(config: &Value) -> bool {
    match config.get("on_child_error") {
        Some(Value::String(s)) => matches!(s.as_str(), "ignore" | "continue" | "continue_on_error"),
        Some(Value::Bool(true)) => true,
        _ => false,
    }
}

/// A child failure resolved into a marked success under the ignore policy:
/// no output, no variable write-back, but the parent can tell the child
/// did not complete normally. The child execution identifier is kept so the
/// parent record drills down to the child execution without renaming the
/// observed namespace.
fn ignored_child_result(
    node_count: u64,
    child_execution_id: &str,
    err: &WorkflowError,
) -> NodeExecutionResult {
    let mut ignored_metadata = HashMap::new();
    {
        use wf_execution_shared::context::node_metadata as keys;
        ignored_metadata.insert(
            keys::NODE_COUNT.to_string(),
            Value::Number(serde_json::Number::from(node_count)),
        );
        ignored_metadata.insert(
            keys::CHILD_EXECUTION_ID.to_string(),
            Value::String(child_execution_id.to_string()),
        );
        ignored_metadata.insert(keys::CHILD_ERROR_IGNORED.to_string(), Value::Bool(true));
        ignored_metadata.insert(
            keys::CHILD_ERROR.to_string(),
            Value::String(wf_types::workflow::error_branch::truncate_summary(
                &err.to_string(),
            )),
        );
    }
    NodeExecutionResult {
        output: Value::Null,
        next_node_ids: Vec::new(),
        metadata: ignored_metadata,
    }
}

/// Shared subgraph execution helper: builds a child `ExecutorContext` and a
/// `WorkflowCoordinator`, applies variable mappings, emits the subgraph
/// start/complete events and records subgraph metrics. SUBGRAPH keeps its
/// independent execution_id semantics (a sub-workflow entity of its own).
pub(crate) async fn execute_subgraph(
    ctx: &NodeExecutionContext,
    config: &Value,
    subgraph: WorkflowGraphStructure,
) -> WorkflowResult<NodeExecutionResult> {
    let handlers = crate::handler::resolve_handler_registry(ctx)
        .map_err(|e| WorkflowError::SubgraphError(e.to_string()))?;

    // Budget inheritance stays at wall-clock, node timeout, and checkpoint
    // switch: step, pause, navigation, and loop caps reset to engine defaults
    // because they scale with the child graph size, while the inherited
    // wall-clock remains the ultimate bound on runaway children.
    let options = WorkflowExecutionOptions {
        policy_pause: None,
        file_scope: None,
        input: Some(ctx.input.clone()),
        max_steps: None,
        timeout: None,
        // Inherit the parent's wall-clock fuses (same reading as the TRIGGER
        // path): a child must not outlive the budget the caller granted the
        // outer execution.
        max_execution_time: ctx.parent_max_execution_time_ms,
        enable_checkpoints: ctx.parent_checkpoints_enabled,
        node_timeout: ctx.parent_node_timeout_ms,
        max_pause_duration: None,
        max_navigation_multiplier: None,
        loop_max_iterations_cap: None,
        cycle_max_revisits_per_node: None,
    };
    tracing::debug!(
        node_id = %ctx.node_id,
        max_execution_time = ?options.max_execution_time,
        node_timeout = ?options.node_timeout,
        enable_checkpoints = ?options.enable_checkpoints,
        "subgraph inherits wall-clock, node timeout, and checkpoint budgets"
    );

    // Subgraphs are independent workflow entities with their own
    // execution_id, and thus their own variable store. Derived through the
    // parent hierarchy manager so the child linkage is the single source.
    let execution_id = wf_common::generate_id();
    let sub_workflow_id = wf_common::generate_id();
    let parent_manager = ctx.hierarchy_manager.clone().ok_or_else(|| {
        WorkflowError::SubgraphError("subgraph requires a parent hierarchy manager".to_string())
    })?;
    let child_manager = parent_manager
        .derive_child(
            execution_id.clone(),
            wf_types::execution::ExecutionType::Workflow,
            None,
        )
        .map_err(|e| {
            if e.is_hierarchy_depth_exceeded() {
                WorkflowError::HierarchyLimitReached(e.to_string())
            } else {
                WorkflowError::SubgraphError(e.to_string())
            }
        })?;

    let mut entity = WorkflowExecutionEntity::new(execution_id.clone(), sub_workflow_id.clone())
        .with_hierarchy_manager(child_manager.clone());
    entity =
        entity.with_execution_type(wf_types::workflow_execution::WorkflowExecutionType::Subgraph);
    // Capture the child's cancellation signal before the entity moves into
    // the coordinator.
    let child_cancellation = entity.get_abort_signal();

    let event_bus = ctx.event_bus.clone();
    let tool_registry = ctx
        .tool_registry
        .clone()
        .unwrap_or_else(|| Arc::new(ToolRegistry::new()));

    let subgraph_metrics = ctx.metrics.as_ref().map(|m| m.subgraph());
    let depth = child_manager.depth();
    if let Some(metrics) = &subgraph_metrics {
        metrics.record_execution_start(&ctx.node_id, &ctx.execution_id, depth);
    }
    let start = wf_common::now();

    // Subgraphs checkpoint through their own depth-adjusted integration;
    // the scope propagates only when this child checkpoints.
    let checkpoints_on = options.enable_checkpoints != Some(false);
    let child_scope = if checkpoints_on {
        ctx.checkpoint_scope.clone()
    } else {
        None
    };
    let child_execution_id = execution_id.clone();
    let mut exec_ctx = ExecutorContext::new(
        execution_id,
        sub_workflow_id,
        event_bus,
        tool_registry,
        options,
    )
    .with_retry_policy(ctx.parent_retry_policy.clone())
    .with_hierarchy_manager(child_manager)
    .with_file_scope(ctx.file_scope.inner.clone());
    // Declared merge strategies ride into the child unless the SUBGRAPH
    // node explicitly opts out with `inherit_merge_strategies: false`,
    // keeping isolation an explicit per-node choice.
    if crate::variable::should_inherit_merge_strategies(Some(config)) {
        if let Some(ref strategies) = ctx.merge_strategies {
            exec_ctx = exec_ctx.with_merge_strategies(strategies.clone());
        }
    }
    if let Some(scope) = child_scope.clone() {
        exec_ctx = exec_ctx.with_checkpoint_scope(scope);
    }
    let exec_ctx = match &ctx.metrics {
        Some(metrics) => exec_ctx.with_metrics(metrics.clone()),
        None => exec_ctx,
    };
    let exec_ctx = match &ctx.resource_registries {
        Some(regs) => exec_ctx.with_resource_registries(regs.clone()),
        None => exec_ctx,
    };
    // Subgraphs inherit the parent's tool-level approval config.
    let exec_ctx = match (
        ctx.tool_approval_options.clone(),
        ctx.tool_approval_handler.clone(),
    ) {
        (None, None) => exec_ctx,
        (options, handler) => exec_ctx.with_tool_approval(options, handler),
    };
    // Subgraphs inherit the parent's prompt-update handler and config
    // so boundary confirmation stays one persisted flow.
    let exec_ctx = match (
        ctx.prompt_update_config.clone(),
        ctx.prompt_update_handler.clone(),
    ) {
        (None, None) => exec_ctx,
        (config, handler) => {
            let exec_ctx = exec_ctx.with_prompt_update_handler(handler);
            match config {
                Some(config) => exec_ctx.with_prompt_update_config(config),
                None => exec_ctx,
            }
        }
    };

    crate::handler::variable_mapping::apply_variable_inputs(
        config,
        &ctx.variables,
        &exec_ctx.variables,
    )?;
    // Message downlink mirrors the fork branch seeding: the child scope
    // starts message-blind unless the caller declares message_inputs.
    // Isolation stays the default; only declared contexts cross over.
    if let Some(inputs) = config.get("message_inputs") {
        crate::message_context::seed_message_inputs(
            &ctx.variables,
            &exec_ctx.variables,
            inputs,
            &format!("SUBGRAPH node '{}'", ctx.node_id),
        )
        .map_err(WorkflowError::SubgraphError)?;
    }
    let sub_variables = exec_ctx.variables.clone();

    emit_subgraph_event(
        ctx.event_bus.as_ref(),
        EventType::SubgraphStarted,
        &ctx.execution_id,
        &ctx.node_id,
        &child_execution_id,
        None,
    );

    let mut coordinator: WorkflowCoordinator =
        match WorkflowCoordinator::new(exec_ctx, subgraph, handlers) {
            Ok(coordinator) => {
                let mut coordinator = coordinator.with_entity(entity);
                if let Some(scope) = child_scope.as_ref() {
                    coordinator = coordinator.with_checkpoint(
                        crate::checkpoint::WorkflowCheckpointIntegration::from_scope(scope, depth),
                    );
                }
                coordinator
            }
            Err(err) => {
                if ignore_child_error(config) {
                    emit_subgraph_event(
                        ctx.event_bus.as_ref(),
                        EventType::SubgraphCompleted,
                        &ctx.execution_id,
                        &ctx.node_id,
                        &child_execution_id,
                        Some("ignored"),
                    );
                    if let Some(metrics) = &subgraph_metrics {
                        metrics.record_execution_complete(
                            &ctx.node_id,
                            &ctx.execution_id,
                            true,
                            (wf_common::now() - start) as f64,
                            Some("subgraph_ignored"),
                        );
                    }
                    return Ok(ignored_child_result(0, &child_execution_id, &err));
                }
                if let Some(metrics) = &subgraph_metrics {
                    metrics.record_execution_complete(
                        &ctx.node_id,
                        &ctx.execution_id,
                        false,
                        (wf_common::now() - start) as f64,
                        Some("subgraph_failed"),
                    );
                }
                return Err(err);
            }
        };

    let exec_result = {
        let mut child_guard = ChildCancelOnDrop {
            token: child_cancellation,
            settled: false,
        };
        let result = coordinator.execute().await;
        child_guard.settled = true;
        result
    };
    let output = match exec_result {
        Ok(output) => {
            crate::handler::variable_mapping::apply_variable_outputs(
                config,
                &sub_variables,
                &ctx.variables,
            )?;
            // Message uplink mirrors the downlink: only declared outputs
            // cross back, and only on success, so partial runs never
            // pollute the parent scope.
            if let Some(outputs) = config.get("message_outputs") {
                crate::message_context::apply_message_outputs(
                    &sub_variables,
                    &ctx.variables,
                    outputs,
                    &format!("SUBGRAPH node '{}'", ctx.node_id),
                )
                .map_err(WorkflowError::SubgraphError)?;
            }
            emit_subgraph_event(
                ctx.event_bus.as_ref(),
                EventType::SubgraphCompleted,
                &ctx.execution_id,
                &ctx.node_id,
                &child_execution_id,
                None,
            );
            if let Some(metrics) = &subgraph_metrics {
                metrics.record_execution_complete(
                    &ctx.node_id,
                    &ctx.execution_id,
                    true,
                    (wf_common::now() - start) as f64,
                    None,
                );
            }
            output
        }
        Err(err) => {
            if ignore_child_error(config) {
                emit_subgraph_event(
                    ctx.event_bus.as_ref(),
                    EventType::SubgraphCompleted,
                    &ctx.execution_id,
                    &ctx.node_id,
                    &child_execution_id,
                    Some("ignored"),
                );
                if let Some(metrics) = &subgraph_metrics {
                    metrics.record_execution_complete(
                        &ctx.node_id,
                        &ctx.execution_id,
                        true,
                        (wf_common::now() - start) as f64,
                        Some("subgraph_ignored"),
                    );
                }
                return Ok(ignored_child_result(
                    coordinator.completed_nodes().len() as u64,
                    &child_execution_id,
                    &err,
                ));
            }
            if let Some(metrics) = &subgraph_metrics {
                metrics.record_execution_complete(
                    &ctx.node_id,
                    &ctx.execution_id,
                    false,
                    (wf_common::now() - start) as f64,
                    Some("subgraph_failed"),
                );
            }
            return Err(err);
        }
    };

    let mut metadata = HashMap::new();
    {
        use wf_execution_shared::context::node_metadata as keys;
        metadata.insert(
            keys::NODE_COUNT.to_string(),
            Value::Number(serde_json::Number::from(
                coordinator.completed_nodes().len() as u64,
            )),
        );
        metadata.insert(
            keys::CHILD_EXECUTION_ID.to_string(),
            Value::String(child_execution_id),
        );
    }

    Ok(NodeExecutionResult {
        output,
        next_node_ids: Vec::new(),
        metadata,
    })
}

fn emit_subgraph_event(
    event_bus: Option<&Arc<EventBus>>,
    event_type: EventType,
    execution_id: &wf_types::Id,
    node_id: &str,
    child_execution_id: &str,
    outcome: Option<&str>,
) {
    let Some(bus) = event_bus else {
        tracing::debug!(execution_id = %execution_id, node_id, ?event_type, "no event bus, skipping subgraph event");
        return;
    };
    let mut metadata = HashMap::from([
        ("node_id".to_string(), Value::String(node_id.to_string())),
        (
            "child_execution_id".to_string(),
            Value::String(child_execution_id.to_string()),
        ),
    ]);
    if let Some(outcome) = outcome {
        metadata.insert("outcome".to_string(), Value::String(outcome.to_string()));
    }
    let event = BaseEvent {
        id: wf_types::Id::new(),
        r#type: event_type,
        timestamp: wf_common::now(),
        workflow_id: None,
        execution_id: Some(execution_id.clone()),
        agent_loop_id: None,

        event_name: None,
        metadata: Some(metadata),
    };
    bus.publish_logged(
        event,
        &format!("workflow={} subgraph={}", execution_id, node_id),
    )
    .ok();
}
