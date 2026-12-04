use async_trait::async_trait;
use serde_json::Value;
use wf_execution_shared::context::{NodeExecutionContext, NodeExecutionResult};
use wf_types::message::Message;
use wf_types::node::StaticNodeType;
use wf_types::trigger::TriggerAction;

use crate::error::{WorkflowError, WorkflowResult};
use crate::handler::trigger::{TriggerContext, TriggerCoordinator};
use crate::handler::NodeHandler;
use crate::message_context;
use crate::trigger::internal;

/// Parse a TriggerAction from a node config value.
///
/// Accepted layouts:
/// - `config.trigger` holding the tagged action object
/// - the config itself holding the tagged action object
pub fn parse_trigger_action(config: &Value) -> Option<TriggerAction> {
    let candidate = config.get("trigger").unwrap_or(config);
    candidate.get("action_type")?;
    serde_json::from_value(candidate.clone()).ok()
}

/// Build a TriggerContext from a NodeExecutionContext.
fn build_trigger_context(ctx: &NodeExecutionContext) -> WorkflowResult<TriggerContext> {
    let mut tctx = TriggerContext::new(
        ctx.execution_id.clone(),
        wf_types::Id::from(ctx.execution_id.clone()),
    )
    .with_variables(ctx.variables.clone());
    tctx.node_id = ctx.node_id.clone();
    match &ctx.event_bus {
        Some(bus) => tctx = tctx.with_event_bus(bus.clone()),
        None => {
            tracing::debug!(
                execution_id = %ctx.execution_id,
                node_id = %ctx.node_id,
                "no event bus attached, trigger context built without an event bus"
            );
        }
    }
    // Wire the typed signal bus (replaces the `__`-prefixed variable protocol).
    if let Some(bus) = &ctx.signal_bus {
        tctx = tctx.with_signal_bus(bus.clone());
    }
    // Wire the session-level cache shared across this node visit's trigger
    // actions.
    if let Some(cache) = &ctx.session_cache {
        tctx = tctx.with_session_cache(cache.clone());
    }
    let handlers = crate::handler::resolve_handler_registry(ctx)?;
    tctx = tctx.with_handlers(handlers);
    if let Some(registry) = &ctx.tool_registry {
        tctx = tctx.with_tool_registry(registry.clone());
    }
    if let Some(metrics) = &ctx.metrics {
        tctx = tctx.with_metrics(metrics.clone());
    }
    if let Some(token) = &ctx.cancellation {
        tctx = tctx.with_cancellation(token.clone());
    }
    tctx = tctx.with_parent_timeouts(ctx.parent_node_timeout_ms, ctx.parent_max_execution_time_ms);
    tctx = tctx.with_parent_checkpoints(ctx.parent_checkpoints_enabled);
    tctx = tctx.with_parent_retry_policy(ctx.parent_retry_policy.clone());
    if let Some(ref strategies) = ctx.merge_strategies {
        tctx = tctx.with_merge_strategies(strategies.clone());
    }
    tctx = tctx.with_file_scope(ctx.file_scope.inner.clone());
    if let Some(manager) = ctx.hierarchy_manager.clone() {
        tctx = tctx.with_hierarchy_manager(manager);
    }
    if let Some(scope) = ctx.checkpoint_scope.clone() {
        tctx = tctx.with_checkpoint_scope(scope);
    }
    Ok(tctx)
}

/// Execute the trigger action and return the next node ids to navigate to.
async fn execute_action(
    action: &TriggerAction,
    ctx: &mut NodeExecutionContext,
) -> WorkflowResult<Vec<String>> {
    let tctx = build_trigger_context(ctx)?;
    let result = TriggerCoordinator::execute(action, "node_trigger", &tctx).await;
    if let Some(err) = &result.error {
        // Rebuild the typed failure from the category the coordinator
        // recorded, so timeouts and cancellations keep their routing
        // semantics instead of collapsing into an untyped trigger error.
        return Err(match result.error_category {
            Some(category) => WorkflowError::NodeFailure {
                node_id: ctx.node_id.clone(),
                category,
                detail: err.clone(),
                failure_source: wf_types::workflow::error_branch::NodeFailureSource::Handler,
            },
            None => WorkflowError::TriggerError(err.clone()),
        });
    }

    if let TriggerAction::SkipNode { node_id } = action {
        if let (Some(target), Some(graph)) = (node_id, ctx.graph_structure.as_ref()) {
            let next = graph
                .edges
                .iter()
                .find(|e| e.source_node_id == *target && !crate::error_branch::is_error_edge(e))
                .map(|e| e.target_node_id.clone())
                .or_else(|| Some(target.clone()));
            if let Some(next) = next {
                return Ok(vec![next]);
            }
        }
    }
    Ok(Vec::new())
}

/// Map `message_inputs` entries from the node input object into workflow
/// variables.
fn map_message_inputs(ctx: &mut NodeExecutionContext) -> WorkflowResult<()> {
    let Some(config) = &ctx.node_config else {
        return Ok(());
    };
    let Some(inputs) = config.get("message_inputs").and_then(|v| v.as_array()) else {
        return Ok(());
    };

    let input_obj = ctx.input.as_object().cloned().unwrap_or_default();
    for entry in inputs {
        let source = entry.get("source_context_id").and_then(|v| v.as_str());
        let internal = entry.get("internal_name").and_then(|v| v.as_str());
        let required = entry
            .get("required")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let (Some(source), Some(internal)) = (source, internal) else {
            continue;
        };

        match input_obj.get(source) {
            Some(value) => {
                // Message inputs are registered as named message contexts
                // (not plain variables): LLM / downstream nodes read them via
                // `context_id`.
                if let Ok(messages) = serde_json::from_value::<Vec<Message>>(value.clone()) {
                    message_context::register_context(&ctx.variables, internal, messages);
                } else {
                    ctx.set_variable(internal, value.clone())?;
                }
            }
            None if required => {
                return Err(WorkflowError::TriggerError(format!(
                    "Required trigger input '{}' (mapped to '{}') is missing",
                    source, internal
                )));
            }
            None => {}
        }
    }
    Ok(())
}

/// Export `variable_outputs` entries: copy the named values from the node
/// input object into workflow variables.
fn export_variable_outputs(ctx: &mut NodeExecutionContext) -> WorkflowResult<()> {
    let Some(config) = &ctx.node_config else {
        return Ok(());
    };
    let Some(outputs) = config.get("variable_outputs").and_then(|v| v.as_array()) else {
        return Ok(());
    };

    let input_obj = ctx.input.as_object().cloned().unwrap_or_default();
    for entry in outputs {
        let internal = entry.get("internal_name").and_then(|v| v.as_str());
        let target = entry.get("target_variable").and_then(|v| v.as_str());
        if let (Some(internal), Some(target)) = (internal, target) {
            if let Some(value) = input_obj.get(internal) {
                ctx.set_variable(target, value.clone())?;
            }
        }
    }
    Ok(())
}

/// Export `message_outputs` entries: expose the named message context as
/// the node output (serialized `Vec<Message>`), so a triggered
/// sub-workflow's final output is the message array (e.g. the compressed
/// summary) that the event-driven trigger listener writes back. The first
/// entry with a non-empty context wins.
fn export_message_outputs(ctx: &mut NodeExecutionContext) -> Option<Value> {
    let config = ctx.node_config.as_ref()?;
    let outputs = config.get("message_outputs").and_then(|v| v.as_array())?;

    for entry in outputs {
        let internal = entry.get("internal_name").and_then(|v| v.as_str())?;
        let messages = message_context::get_context(&ctx.variables, internal);
        if messages.is_empty() {
            continue;
        }
        return serde_json::to_value(&messages).ok();
    }
    None
}

/// START_FROM_MESSAGE: initializes workflow state from trigger input and
/// optionally applies a trigger action from the node config.
pub struct StartFromMessageHandler;

#[async_trait]
impl NodeHandler for StartFromMessageHandler {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::StartFromMessage
    }

    async fn execute(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
        self.execute_inner(ctx).await.map_err(Into::into)
    }
}

impl StartFromMessageHandler {
    async fn execute_inner(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> WorkflowResult<NodeExecutionResult> {
        let marker_set = ctx
            .get_variable(&internal::completed_marker(&ctx.node_id))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if marker_set
            && crate::loop_state::should_honor_completed_marker(&ctx.variables, &ctx.node_id)?
        {
            return Ok(NodeExecutionResult::simple(ctx.input.clone()));
        }
        ctx.set_internal_variable(internal::completed_marker(&ctx.node_id), Value::from(true));

        map_message_inputs(ctx)?;

        let next_node_ids = match ctx.node_config.as_ref().and_then(parse_trigger_action) {
            Some(action) => execute_action(&action, ctx).await?,
            None => Vec::new(),
        };

        Ok(NodeExecutionResult::with_next_nodes(
            ctx.input.clone(),
            next_node_ids,
        ))
    }
}

/// CONTINUE_FROM_MESSAGE: hands data back to the main workflow and applies
/// a trigger action from the node config when present.
pub struct ContinueFromMessageHandler;

#[async_trait]
impl NodeHandler for ContinueFromMessageHandler {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::ContinueFromMessage
    }

    async fn execute(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
        self.execute_inner(ctx).await.map_err(Into::into)
    }
}

impl ContinueFromMessageHandler {
    async fn execute_inner(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> WorkflowResult<NodeExecutionResult> {
        let marker_set = ctx
            .get_variable(&internal::completed_marker(&ctx.node_id))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if marker_set
            && crate::loop_state::should_honor_completed_marker(&ctx.variables, &ctx.node_id)?
        {
            return Ok(NodeExecutionResult::simple(ctx.input.clone()));
        }
        ctx.set_internal_variable(internal::completed_marker(&ctx.node_id), Value::from(true));

        export_variable_outputs(ctx)?;
        let message_output = export_message_outputs(ctx);

        let next_node_ids = match ctx.node_config.as_ref().and_then(parse_trigger_action) {
            Some(action) => execute_action(&action, ctx).await?,
            None => Vec::new(),
        };

        // The node output is the exported message array when present (the
        // compression sub-workflow's final output), the node input otherwise.
        let output = message_output.unwrap_or_else(|| ctx.input.clone());
        Ok(NodeExecutionResult::with_next_nodes(output, next_node_ids))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use dashmap::DashMap;
    use wf_execution_shared::context::ExecutorContext;
    use wf_tools::registry::ToolRegistry;
    use wf_types::message::Message;
    use wf_types::workflow::EdgeType;
    use wf_types::workflow_execution::{
        WorkflowEdge, WorkflowExecutionOptions, WorkflowGraphStructure, WorkflowNode,
    };

    use crate::coordinator::WorkflowCoordinator;
    use crate::entity::WorkflowExecutionEntity;
    use crate::handler::HandlerRegistry;

    fn options_with_input(input: serde_json::Value) -> WorkflowExecutionOptions {
        WorkflowExecutionOptions {
            policy_pause: None,
            file_scope: None,
            input: Some(input),
            max_steps: None,
            timeout: None,
            max_execution_time: None,
            enable_checkpoints: Some(false),
            node_timeout: None,
            max_pause_duration: None,
            max_navigation_multiplier: None,
            loop_max_iterations_cap: None,
            cycle_max_revisits_per_node: None,
        }
    }

    fn node(id: &str, node_type: &str, inner: serde_json::Value) -> WorkflowNode {
        WorkflowNode {
            id: id.to_string(),
            name: Some(id.to_string()),
            node_type: node_type.to_string(),
            inner,
        }
    }

    fn edge(source: &str, target: &str) -> WorkflowEdge {
        WorkflowEdge {
            id: format!("{}-{}", source, target),
            source_node_id: source.to_string(),
            target_node_id: target.to_string(),
            r#type: EdgeType::Default,
            condition: None,
            label: None,
            description: None,
            error_route: None,
        }
    }

    fn build_graph(nodes: Vec<WorkflowNode>, edges: Vec<WorkflowEdge>) -> WorkflowGraphStructure {
        WorkflowGraphStructure {
            nodes,
            edges,
            start_node_id: Some("start".to_string()),
            end_node_ids: vec!["end".to_string()],
            error_default: None,
        }
    }

    async fn run(
        graph: WorkflowGraphStructure,
        options: WorkflowExecutionOptions,
    ) -> WorkflowResult<Value> {
        let handlers = {
            let mut reg = HandlerRegistry::new();
            reg.register_defaults(std::sync::Arc::new(wf_llm::LlmGateway::new()));
            reg.into_arc()
        };
        // Production always injects a typed signal bus (see the wf-runtime
        // bootstrap): pause/stop trigger actions publish through it, so the
        // test harness must wire one too or the signals are dropped and the
        // run completes instead of pausing or stopping.
        let signal_bus = Arc::new(wf_core::internal_signal::InternalSignalBus::new());
        let exec_ctx = ExecutorContext::new(
            wf_common::generate_id(),
            wf_common::generate_id(),
            None,
            Arc::new(ToolRegistry::new()),
            options,
        )
        .with_signal_bus(signal_bus);
        let entity = WorkflowExecutionEntity::new(
            exec_ctx.execution_id.clone(),
            exec_ctx.workflow_id.clone(),
        );
        let mut coordinator =
            WorkflowCoordinator::new(exec_ctx, graph, handlers)?.with_entity(entity);
        coordinator.execute().await
    }

    fn msg(role: wf_types::message::MessageRole, text: &str) -> Message {
        Message {
            id: wf_types::Id::new(),
            role,
            content: wf_types::message::MessageContentValue::Text(text.to_string()),
            timestamp: wf_common::now(),
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }
    }

    #[test]
    fn test_parse_trigger_action() {
        let config = serde_json::json!({
            "trigger": {
                "action_type": "set_variable",
                "variable_name": "x",
                "value": 42
            }
        });
        let action = parse_trigger_action(&config).expect("action should parse");
        assert!(matches!(
            action,
            TriggerAction::SetVariable { ref variable_name, .. } if variable_name == "x"
        ));

        assert!(parse_trigger_action(&serde_json::json!({"id": "n1"})).is_none());
    }

    #[tokio::test]
    async fn continue_from_message_exports_message_outputs() {
        let vars = std::sync::Arc::new(DashMap::new());
        crate::message_context::append_context(
            &vars,
            "compressed",
            vec![msg(wf_types::message::MessageRole::Assistant, "summary")],
        );

        let mut ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "llm-summary-end".to_string(),
            StaticNodeType::ContinueFromMessage,
            Value::Null,
            vars,
        )
        .with_node_config(serde_json::json!({
            "message_outputs": [{
                "internal_name": "compressed",
                "target_context_id": "current"
            }]
        }));

        let handler = ContinueFromMessageHandler;
        let result = handler.execute(&mut ctx).await.unwrap();
        let messages: Vec<Message> = serde_json::from_value(result.output).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(
            messages[0].content,
            wf_types::message::MessageContentValue::Text("summary".to_string())
        );
    }

    #[tokio::test]
    async fn camel_case_message_outputs_are_not_honored() {
        // The camelCase compat read is gone: only `message_outputs` routes.
        // A camelCase-only config behaves exactly like an absent one.
        let vars = std::sync::Arc::new(DashMap::new());
        crate::message_context::append_context(
            &vars,
            "compressed",
            vec![msg(wf_types::message::MessageRole::Assistant, "summary")],
        );

        let mut ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "end-node".to_string(),
            StaticNodeType::ContinueFromMessage,
            Value::String("plain".to_string()),
            vars,
        )
        .with_node_config(serde_json::json!({
            "messageOutputs": [{
                "internalName": "compressed",
                "targetContextId": "current"
            }]
        }));

        let handler = ContinueFromMessageHandler;
        let result = handler.execute(&mut ctx).await.unwrap();
        assert_eq!(result.output, Value::String("plain".to_string()));
    }

    #[tokio::test]
    async fn continue_from_message_falls_back_to_input_without_message_outputs() {
        let vars = std::sync::Arc::new(DashMap::new());
        let mut ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "end-node".to_string(),
            StaticNodeType::ContinueFromMessage,
            Value::String("plain".to_string()),
            vars,
        )
        .with_node_config(serde_json::json!({}));

        let handler = ContinueFromMessageHandler;
        let result = handler.execute(&mut ctx).await.unwrap();
        assert_eq!(result.output, Value::String("plain".to_string()));
    }

    #[tokio::test]
    async fn test_start_from_message_maps_message_inputs() {
        let graph = build_graph(
            vec![
                node("start", "START", serde_json::json!({})),
                node(
                    "trigger",
                    "START_FROM_MESSAGE",
                    serde_json::json!({
                        "message_inputs": [{
                            "source_context_id": "user_name",
                            "internal_name": "greeting",
                            "required": true
                        }]
                    }),
                ),
                node("end", "END", serde_json::json!({})),
            ],
            vec![edge("start", "trigger"), edge("trigger", "end")],
        );

        let result = run(
            graph.clone(),
            options_with_input(serde_json::json!({"user_name": "alice"})),
        )
        .await;
        assert!(result.is_ok(), "workflow should run: {:?}", result.err());

        let missing = run(graph, options_with_input(serde_json::json!({}))).await;
        assert!(missing.is_err(), "missing required input must fail");
    }

    #[tokio::test]
    async fn test_trigger_action_pause_and_stop() {
        let graph = build_graph(
            vec![
                node("start", "START", serde_json::json!({})),
                node(
                    "trigger",
                    "CONTINUE_FROM_MESSAGE",
                    serde_json::json!({
                        "trigger": { "action_type": "pause_workflow_execution" }
                    }),
                ),
                node("end", "END", serde_json::json!({})),
            ],
            vec![edge("start", "trigger"), edge("trigger", "end")],
        );

        let paused = run(graph, options_with_input(Value::Null)).await;
        assert!(paused.is_err());
        assert!(paused.unwrap_err().to_string().contains("paused"));

        let stop_graph = build_graph(
            vec![
                node("start", "START", serde_json::json!({})),
                node(
                    "trigger",
                    "CONTINUE_FROM_MESSAGE",
                    serde_json::json!({
                        "trigger": { "action_type": "stop_workflow_execution" }
                    }),
                ),
                node("end", "END", serde_json::json!({})),
            ],
            vec![edge("start", "trigger"), edge("trigger", "end")],
        );

        let stopped = run(stop_graph, options_with_input(Value::Null)).await;
        assert!(stopped.is_err());
        assert!(stopped.unwrap_err().to_string().contains("stopped"));
    }

    #[tokio::test]
    async fn completed_marker_does_not_suppress_new_loop_iteration() {
        use std::collections::HashMap;

        use crate::loop_state::{enter_loop, record_iteration_completion, LoopState};
        use crate::trigger::internal::completed_marker;

        let vars = Arc::new(DashMap::new());
        enter_loop(
            &vars,
            LoopState {
                loop_id: "l1".to_string(),
                iterable: Value::Null,
                current_index: 0,
                max_iterations: 10,
                iteration_count: 0,
                variable_name: None,
                imported_variables: Vec::new(),
                imported_snapshots: HashMap::new(),
                iteration_started: false,
                iteration_nodes: Vec::new(),
            },
        )
        .unwrap();
        // Stale marker left by the previous iteration.
        vars.insert(completed_marker("msg1"), Value::Bool(true));

        let config = serde_json::json!({
            "variable_outputs": [{"internal_name": "v", "target_variable": "greeting"}]
        });
        // New iteration: the node is absent from `iteration_nodes`, so the
        // stale marker must not suppress re-execution.
        let mut ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "msg1".to_string(),
            StaticNodeType::ContinueFromMessage,
            serde_json::json!({"v": "alice"}),
            vars.clone(),
        )
        .with_node_config(config.clone());
        let result = ContinueFromMessageHandler
            .execute(&mut ctx)
            .await
            .expect("new iteration must re-execute");
        assert_eq!(result.output, serde_json::json!({"v": "alice"}));
        assert_eq!(
            vars.get("greeting").map(|v| v.clone()),
            Some(Value::String("alice".to_string()))
        );

        // Same iteration after recording completion: the marker suppresses
        // the duplicate trigger instead.
        record_iteration_completion(&vars, "msg1").unwrap();
        let mut ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "msg1".to_string(),
            StaticNodeType::ContinueFromMessage,
            serde_json::json!({"v": "bob"}),
            vars.clone(),
        )
        .with_node_config(config);
        let result = ContinueFromMessageHandler
            .execute(&mut ctx)
            .await
            .expect("repeat visit must not fail");
        assert_eq!(result.output, serde_json::json!({"v": "bob"}));
        assert_eq!(
            vars.get("greeting").map(|v| v.clone()),
            Some(Value::String("alice".to_string())),
            "completed iteration must not re-export"
        );
    }
}
