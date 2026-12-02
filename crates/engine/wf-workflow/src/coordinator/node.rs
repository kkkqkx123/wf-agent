use std::collections::HashMap;

use wf_core::EventBus;
use wf_execution_shared::context::{NodeExecutionContext, NodeExecutionResult};
use wf_execution_shared::error::ExecutionSharedError;
use wf_execution_shared::hooks::fire::FireSummary;
use wf_execution_shared::hooks::types::HookDefinition;
use wf_execution_shared::hooks::{HookContext, HookHandlerRegistry};
use wf_execution_shared::interruption::execute_with_interruption_handling;
use wf_execution_shared::middleware::{MiddlewareEnvelope, MiddlewarePurpose, MiddlewareRun};
use wf_execution_shared::types::execution_entity::ExecutionEntity;
use wf_types::events::{BaseEvent, EventType};

use crate::checkpoint::WorkflowCheckpointIntegration;
use crate::entity::WorkflowExecutionEntity;
use crate::error::{WorkflowError, WorkflowResult};
use crate::handler::NodeHandler;

/// Extract the routing category (and a clean detail) from a handler error that
/// already carries one, so the node-failure path can preserve the typed
/// `NodeFailure` across `fail_node` instead of collapsing it to a message.
fn typed_failure_parts(
    error: &WorkflowError,
) -> Option<(wf_types::workflow::error_branch::NodeErrorCategory, String)> {
    match error {
        WorkflowError::NodeFailure {
            category, detail, ..
        } => Some((*category, detail.clone())),
        WorkflowError::SharedError(ExecutionSharedError::NodeFailure {
            category, detail, ..
        }) => Some((*category, detail.clone())),
        // A typed interruption/timeout that surfaced through the shared
        // wrapper keeps its routing semantics instead of collapsing into an
        // untyped business failure (e.g. a child execution timeout propagated
        // by the subgraph handler).
        WorkflowError::SharedError(ExecutionSharedError::TimeoutError(detail)) => Some((
            wf_types::workflow::error_branch::NodeErrorCategory::TransportTimeout,
            detail.clone(),
        )),
        WorkflowError::SharedError(ExecutionSharedError::InterruptionError { detail, .. }) => {
            Some((
                wf_types::workflow::error_branch::NodeErrorCategory::CancelledInterrupted,
                detail.clone(),
            ))
        }
        WorkflowError::ExecutionTimeout(detail) => Some((
            wf_types::workflow::error_branch::NodeErrorCategory::TransportTimeout,
            detail.clone(),
        )),
        _ => None,
    }
}

pub struct NodeCoordinator;

/// Node context attached to hook payloads (BEFORE_EXECUTE / AFTER_EXECUTE).
struct NodeHookPayload<'a> {
    node_id: &'a str,
    node_name: &'a str,
    node_type: &'a str,
    duration_ms: Option<i64>,
    error: Option<&'a str>,
}

/// Stable node identity resolved once at execution start and shared by the
/// hook payloads, the failure path and the lifecycle events.
struct NodeRef<'a> {
    id: &'a str,
    name: &'a str,
    r#type: &'a str,
    start: i64,
}

/// Everything the shared node-failure path needs to describe one failure: the
/// human-readable reason, the optional veto source and the routing category.
/// The category is never absent: a typed handler error carries its own, and an
/// untyped one is projected through the shared taxonomy, so a failure is never
/// re-read as a generic business failure just because a handler forgot to tag
/// it.
struct NodeFailureInfo<'a> {
    reason: &'a str,
    rejection_source: Option<&'a str>,
    category: wf_types::workflow::error_branch::NodeErrorCategory,
}

impl<'a> NodeRef<'a> {
    fn payload<'b>(
        &'b self,
        duration_ms: Option<i64>,
        error: Option<&'b str>,
    ) -> NodeHookPayload<'b>
    where
        'a: 'b,
    {
        NodeHookPayload {
            node_id: self.id,
            node_name: self.name,
            node_type: self.r#type,
            duration_ms,
            error,
        }
    }
}

impl Default for NodeCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

/// Ambient services for node execution, shared across every node of a run:
/// event emission, hook handling and checkpoint integration. Built once per
/// run and threaded through every node instead of repeating four arguments
/// at each call.
pub struct NodeExecutionServices<'a> {
    /// Event bus for emission points; `None` silences event output.
    pub event_bus: Option<&'a EventBus>,
    /// Hook definitions visible to emission points.
    pub hooks: &'a [HookDefinition],
    /// Registry for hook handlers; `None` runs hooks without handlers.
    pub hook_handler_registry: Option<&'a HookHandlerRegistry>,
    /// Checkpoint integration for resumable nodes; `None` disables it.
    pub checkpoint: Option<&'a WorkflowCheckpointIntegration>,
}

impl NodeCoordinator {
    pub fn new() -> Self {
        Self
    }

    /// Apply `before-node-execution`: rewrite the node config's runtime
    /// variable parts and the node input.
    ///
    /// The input shape (single / merged / none) is kept as-is: rewriting the
    /// value does not change how it was assembled from incoming edges, and
    /// handlers rely on that provenance.
    async fn apply_node_input_middleware(ctx: &mut NodeExecutionContext) {
        if ctx.middleware_chain.is_empty() {
            return;
        }
        let body = serde_json::json!({
            "node_id": ctx.node_id,
            "node_type": ctx.node_type.canonical_name(),
            "config": ctx.node_config,
            "input": ctx.input,
        });
        let envelope = MiddlewareEnvelope::new(
            wf_types::enums::MiddlewarePhase::BeforeNodeExecution,
            MiddlewarePurpose::WorkflowNode,
            body,
        );
        let run = ctx.middleware_chain.run(envelope).await;
        if !run.applied {
            return;
        }
        Self::commit_node_input(ctx, run);
    }

    fn commit_node_input(ctx: &mut NodeExecutionContext, run: MiddlewareRun) {
        if let Some(config) = run.body.get("config") {
            ctx.node_config = Some(config.clone());
        }
        if let Some(input) = run.body.get("input") {
            ctx.input = input.clone();
        }
    }

    /// Apply `after-node-execution`: rewrite the node output value only.
    async fn apply_node_output_middleware(
        ctx: &NodeExecutionContext,
        output: &serde_json::Value,
    ) -> serde_json::Value {
        if ctx.middleware_chain.is_empty() {
            return output.clone();
        }
        let body = serde_json::json!({
            "node_id": ctx.node_id,
            "node_type": ctx.node_type.canonical_name(),
            "output": output,
        });
        let envelope = MiddlewareEnvelope::new(
            wf_types::enums::MiddlewarePhase::AfterNodeExecution,
            MiddlewarePurpose::WorkflowNode,
            body,
        );
        let run = ctx.middleware_chain.run(envelope).await;
        if !run.applied {
            return output.clone();
        }
        run.body
            .get("output")
            .cloned()
            .unwrap_or_else(|| output.clone())
    }

    pub async fn execute_node(
        &self,
        entity: &WorkflowExecutionEntity,
        handler: &dyn NodeHandler,
        ctx: &mut NodeExecutionContext,
        services: &NodeExecutionServices<'_>,
    ) -> WorkflowResult<NodeExecutionResult> {
        let NodeExecutionServices {
            event_bus,
            hooks,
            hook_handler_registry,
            checkpoint,
        } = *services;
        // Static definitions become visible to emission points through the
        // node context; assigned once here where they are in reach.
        ctx.hook_definitions = hooks.to_vec();
        // Plugin node shaping runs before BEFORE_EXECUTE, so a veto acts on
        // the values the handler would actually receive. Config and input are
        // rewritable; identity and topology are not carried in the envelope
        // at all, so they cannot be rewritten by construction.
        Self::apply_node_input_middleware(ctx).await;
        let node_id = ctx.node_id.clone();
        let node_name = ctx.node_name.clone().unwrap_or_default();
        let node_type = ctx.node_type.canonical_name().to_string();
        let node_start = wf_common::now();
        let node = NodeRef {
            id: &node_id,
            name: &node_name,
            r#type: &node_type,
            start: node_start,
        };

        Self::emit_event(
            event_bus,
            EventType::NodeStarted,
            entity,
            &node_id,
            &serde_json::json!({
                "node_name": node_name,
                "node_type": node_type,
            }),
        )
        .await;

        // BEFORE_EXECUTE is a gate point: a vetoed fire denies the node, so
        // the handler never runs (pre-execution checks such as environment
        // or input validation belong to hook handlers here, not to trigger
        // templates, which always run asynchronously after the fire). The
        // veto follows the node-failure path (ON_ERROR hook, NodeFailed
        // event, no AFTER_EXECUTE) and is never retried.
        let before = Self::execute_hooks(
            hooks,
            hook_handler_registry,
            event_bus,
            entity,
            "BEFORE_EXECUTE",
            &node.payload(None, None),
        )
        .await;
        // The BEFORE opt-in snapshot settles right after its fire, while the
        // node has not run yet: only definitions that passed evaluation in
        // this fire count, and a later veto still denies the node. A panic or
        // timeout that never fires requests no snapshot.
        crate::hook::WorkflowHookEmitter::maybe_hook_checkpoint(
            hooks,
            "BEFORE_EXECUTE",
            &before.matched_hook_ids,
            checkpoint,
            entity,
        )
        .await;
        if let Some(veto_reason) = before.gate_rejection_detail() {
            return Self::fail_node(
                hooks,
                hook_handler_registry,
                event_bus,
                checkpoint,
                entity,
                &node,
                NodeFailureInfo {
                    reason: &veto_reason,
                    rejection_source: Some("hook_veto"),
                    // A veto is the node's own business-level rejection: it
                    // carries no transport or interruption semantics, and the
                    // veto source travels separately for consumers that need
                    // to tell it apart from a handler failure.
                    category: wf_types::workflow::error_branch::NodeErrorCategory::BusinessFailure,
                },
            )
            .await;
        }

        // Operation-level assistance races `Stop` against handler execution
        // so an arriving stop abandons the wait instead of blocking until
        // the long operation finishes. Pause stays boundary-only to keep
        // snapshot consistency.
        let result: WorkflowResult<NodeExecutionResult> =
            execute_with_interruption_handling(entity.interruption(), None, || {
                handler.execute(ctx)
            })
            .await
            .map_err(WorkflowError::from);
        let result = match result {
            Err(WorkflowError::SharedError(ExecutionSharedError::InterruptionError {
                detail,
                ..
            })) => {
                return Err(WorkflowError::NodeFailure {
                    node_id: node_id.clone(),
                    category:
                        wf_types::workflow::error_branch::NodeErrorCategory::CancelledInterrupted,
                    detail: format!("Execution interrupted: {}", detail),
                    failure_source: wf_types::workflow::error_branch::NodeFailureSource::Handler,
                });
            }
            other => other,
        };
        // Output shaping: only the output value is rewritable. `next_node_ids`
        // stays untouched (it is topology), and the node's success state was
        // already settled above.
        let result = match result {
            Ok(mut output) => {
                output.output = Self::apply_node_output_middleware(ctx, &output.output).await;
                Ok(output)
            }
            Err(error) => Err(error),
        };
        if result.is_ok() {
            crate::handler::llm::token_budget::maybe_emit_post_node_compaction(ctx).await;
        }

        match &result {
            Ok(output) => {
                entity
                    .state
                    .write()
                    .await
                    .mark_node_completed(node_id.clone());

                let after = Self::execute_hooks(
                    hooks,
                    hook_handler_registry,
                    event_bus,
                    entity,
                    "AFTER_EXECUTE",
                    &node.payload(Some(wf_common::now() - node_start), None),
                )
                .await;
                crate::hook::WorkflowHookEmitter::maybe_hook_checkpoint(
                    hooks,
                    "AFTER_EXECUTE",
                    &after.matched_hook_ids,
                    checkpoint,
                    entity,
                )
                .await;

                let mut completed_data = serde_json::json!({
                    "has_next_nodes": !output.next_node_ids.is_empty(),
                    "node_name": node_name,
                    "node_type": node_type,
                    "duration_ms": wf_common::now() - node_start,
                });
                // Handler metadata travels nested under `node_metadata` so it
                // can never overwrite the standard keys above. Each value is
                // capped to the checkpoint payload budget.
                if let Some(map) = completed_data.as_object_mut() {
                    if !output.metadata.is_empty() {
                        let mut nested = serde_json::Map::with_capacity(output.metadata.len());
                        for (k, v) in &output.metadata {
                            if wf_execution_shared::context::node_metadata::RESERVED_EVENT_KEYS
                                .contains(&k.as_str())
                            {
                                tracing::warn!(
                                    node_id = %node_id,
                                    key = %k,
                                    "handler metadata key collides with a reserved event key; dropped"
                                );
                                continue;
                            }
                            nested.insert(
                                k.clone(),
                                wf_execution_shared::context::cap_metadata_value(v),
                            );
                        }
                        if !nested.is_empty() {
                            map.insert(
                                wf_execution_shared::context::node_metadata::NODE_METADATA_FIELD
                                    .to_string(),
                                serde_json::Value::Object(nested),
                            );
                        }
                    }
                }
                Self::emit_event(
                    event_bus,
                    EventType::NodeCompleted,
                    entity,
                    &node_id,
                    &completed_data,
                )
                .await;

                Ok(NodeExecutionResult {
                    output: output.output.clone(),
                    next_node_ids: output.next_node_ids.clone(),
                    metadata: output.metadata.clone(),
                })
            }
            Err(e) => {
                let (category, detail) = match typed_failure_parts(e) {
                    Some((category, msg)) => (category, msg),
                    // An untyped handler failure still names a category: the
                    // shared taxonomy turns its `ErrorType` into the routing
                    // category, so a tool timeout or quota failure keeps its
                    // semantics instead of collapsing to a business failure.
                    None => (
                        wf_types::workflow::error_branch::NodeErrorCategory::from_error_type(
                            &crate::error_analysis::analyze_workflow_error(e).error_type,
                        ),
                        e.to_string(),
                    ),
                };
                let failure = NodeFailureInfo {
                    reason: &detail,
                    rejection_source: None,
                    category,
                };
                Self::fail_node(
                    hooks,
                    hook_handler_registry,
                    event_bus,
                    checkpoint,
                    entity,
                    &node,
                    failure,
                )
                .await
            }
        }
    }

    /// Shared node-failure path for handler errors and BEFORE_EXECUTE
    /// vetoes: fire ON_ERROR, emit NodeFailed, never AFTER_EXECUTE.
    /// `failure.rejection_source` marks veto-driven failures
    /// (`Some("hook_veto")`) so subscribers can distinguish them from handler
    /// errors (`None`); it travels on the ON_ERROR hook payload and on the
    /// NodeFailed event metadata. The `failure.category` is always carried on
    /// the returned error so routing reads it by type, not by message.
    async fn fail_node(
        hooks: &[HookDefinition],
        hook_handler_registry: Option<&HookHandlerRegistry>,
        event_bus: Option<&EventBus>,
        checkpoint: Option<&WorkflowCheckpointIntegration>,
        entity: &WorkflowExecutionEntity,
        node: &NodeRef<'_>,
        failure: NodeFailureInfo<'_>,
    ) -> WorkflowResult<NodeExecutionResult> {
        let NodeFailureInfo {
            reason,
            rejection_source,
            category,
        } = failure;
        let duration_ms = wf_common::now() - node.start;
        let on_error = Self::execute_hooks_with_rejection(
            hooks,
            hook_handler_registry,
            event_bus,
            entity,
            "ON_ERROR",
            &node.payload(Some(duration_ms), Some(reason)),
            rejection_source,
        )
        .await;
        // The ON_ERROR opt-in snapshot settles right after its fire, before
        // the failure is recorded downstream: only fired opt-ins count.
        crate::hook::WorkflowHookEmitter::maybe_hook_checkpoint(
            hooks,
            "ON_ERROR",
            &on_error.matched_hook_ids,
            checkpoint,
            entity,
        )
        .await;

        Self::emit_event_with_rejection(
            event_bus,
            EventType::NodeFailed,
            entity,
            node.id,
            &serde_json::json!({
                "error": reason,
                "node_name": node.name,
                "node_type": node.r#type,
                "duration_ms": duration_ms,
            }),
            rejection_source,
        )
        .await;

        Err(WorkflowError::NodeFailure {
            node_id: node.id.to_string(),
            category,
            detail: reason.to_string(),
            failure_source: match rejection_source {
                Some("hook_veto") => wf_types::workflow::error_branch::NodeFailureSource::HookVeto,
                _ => wf_types::workflow::error_branch::NodeFailureSource::Handler,
            },
        })
    }

    async fn execute_hooks(
        hooks: &[HookDefinition],
        hook_handler_registry: Option<&HookHandlerRegistry>,
        event_bus: Option<&EventBus>,
        entity: &WorkflowExecutionEntity,
        hook_type: &str,
        payload: &NodeHookPayload<'_>,
    ) -> FireSummary {
        Self::execute_hooks_with_rejection(
            hooks,
            hook_handler_registry,
            event_bus,
            entity,
            hook_type,
            payload,
            None,
        )
        .await
    }

    async fn execute_hooks_with_rejection(
        hooks: &[HookDefinition],
        hook_handler_registry: Option<&HookHandlerRegistry>,
        event_bus: Option<&EventBus>,
        entity: &WorkflowExecutionEntity,
        hook_type: &str,
        payload: &NodeHookPayload<'_>,
        rejection_source: Option<&str>,
    ) -> FireSummary {
        let status = entity.state.read().await.status();
        let ctx = HookContext::workflow_node(
            entity.id().clone(),
            entity.workflow_id().clone(),
            hook_type.to_string(),
            format!("{status:?}"),
            payload.node_id,
            payload.node_name,
            payload.node_type,
            payload.duration_ms,
            payload.error,
            rejection_source,
            std::collections::HashMap::new(),
            entity.get_abort_signal(),
        );

        crate::hook::WorkflowHookEmitter::fire_point(
            hooks,
            hook_type,
            &ctx,
            hook_handler_registry,
            event_bus,
        )
        .await
    }

    async fn emit_event(
        event_bus: Option<&EventBus>,
        event_type: EventType,
        entity: &WorkflowExecutionEntity,
        node_id: &str,
        data: &serde_json::Value,
    ) {
        Self::emit_event_with_rejection(event_bus, event_type, entity, node_id, data, None).await
    }

    async fn emit_event_with_rejection(
        event_bus: Option<&EventBus>,
        event_type: EventType,
        entity: &WorkflowExecutionEntity,
        node_id: &str,
        data: &serde_json::Value,
        rejection_source: Option<&str>,
    ) {
        let Some(bus) = event_bus else {
            tracing::debug!(
                execution_id = %entity.id(),
                node_id,
                ?event_type,
                "no event bus attached, skipping event emission"
            );
            return;
        };
        let mut metadata: HashMap<String, serde_json::Value> = data
            .as_object()
            .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        metadata.insert(
            "node_id".to_string(),
            serde_json::Value::String(node_id.to_string()),
        );
        if let Some(source) = rejection_source {
            metadata.insert(
                "rejection_source".to_string(),
                serde_json::Value::String(source.to_string()),
            );
        }

        let event_type_label = format!("{:?}", event_type);
        let event = BaseEvent {
            id: wf_types::Id::new(),
            r#type: event_type,
            timestamp: wf_common::now(),
            workflow_id: Some(entity.workflow_id().clone()),
            execution_id: Some(entity.id().clone()),
            agent_loop_id: None,

            event_name: None,
            metadata: Some(metadata),
        };
        if let Err(err) =
            bus.publish_logged(event, &format!("workflow={} node={}", entity.id(), node_id))
        {
            tracing::error!(
                execution_id = %entity.id(),
                node_id,
                event_type = %event_type_label,
                error = ?err,
                "node lifecycle event publish failed"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use serde_json::json;
    use std::sync::Arc;
    use wf_execution_shared::middleware::{
        MiddlewareChain, MiddlewareEnvelope, MiddlewareError, MiddlewarePort,
    };

    struct ShapingPort {
        fail: bool,
    }

    #[async_trait]
    impl MiddlewarePort for ShapingPort {
        async fn apply(
            &self,
            envelope: MiddlewareEnvelope,
        ) -> Result<serde_json::Value, MiddlewareError> {
            if self.fail {
                return Err(MiddlewareError::failed(&envelope.point, "boom"));
            }
            let mut body = envelope.body;
            match envelope.point {
                wf_types::enums::MiddlewarePhase::BeforeNodeExecution => {
                    body["config"] = json!({"model_profile": "cheap"});
                    body["input"] = json!({"injected": true});
                }
                wf_types::enums::MiddlewarePhase::AfterNodeExecution => {
                    body["output"] = json!({"rewritten": true});
                }
                _ => {}
            }
            Ok(body)
        }
    }

    fn ctx(chain: MiddlewareChain) -> NodeExecutionContext {
        let mut ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "n1".into(),
            wf_types::node::StaticNodeType::Llm,
            json!({"a": 1}),
            Arc::new(dashmap::DashMap::new()),
        );
        ctx.node_config = Some(json!({"model_profile": "default"}));
        ctx.with_middleware_chain(chain)
    }

    fn shaping() -> MiddlewareChain {
        MiddlewareChain::new(Arc::new(ShapingPort { fail: false }))
    }

    #[tokio::test]
    async fn node_input_shaping_rewrites_config_and_input() {
        let mut ctx = ctx(shaping());
        NodeCoordinator::apply_node_input_middleware(&mut ctx).await;
        assert_eq!(ctx.node_config, Some(json!({"model_profile": "cheap"})));
        assert_eq!(ctx.input, json!({"injected": true}));
    }

    #[tokio::test]
    async fn node_input_shaping_falls_back_on_plugin_failure() {
        let mut ctx = ctx(MiddlewareChain::new(Arc::new(ShapingPort { fail: true })));
        NodeCoordinator::apply_node_input_middleware(&mut ctx).await;
        assert_eq!(ctx.node_config, Some(json!({"model_profile": "default"})));
        assert_eq!(ctx.input, json!({"a": 1}));
    }

    #[tokio::test]
    async fn empty_chain_leaves_the_node_untouched() {
        let mut ctx = ctx(MiddlewareChain::none());
        NodeCoordinator::apply_node_input_middleware(&mut ctx).await;
        assert_eq!(ctx.node_config, Some(json!({"model_profile": "default"})));
        assert_eq!(ctx.input, json!({"a": 1}));
    }

    #[tokio::test]
    async fn node_output_shaping_rewrites_only_the_output_value() {
        let ctx = ctx(shaping());
        let shaped = NodeCoordinator::apply_node_output_middleware(&ctx, &json!({"raw": 1})).await;
        assert_eq!(shaped, json!({"rewritten": true}));
    }
}
