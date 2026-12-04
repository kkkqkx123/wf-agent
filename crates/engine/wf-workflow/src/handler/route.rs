use std::collections::HashMap;

use async_trait::async_trait;
use serde_json::Value;
use wf_execution_shared::context::{NodeExecutionContext, NodeExecutionResult};
use wf_types::node::StaticNodeType;

use crate::error::WorkflowResult;
use crate::handler::NodeHandler;

pub struct RouteHandler;

#[async_trait]
impl NodeHandler for RouteHandler {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::Route
    }

    async fn execute(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
        self.execute_inner(ctx).await.map_err(Into::into)
    }
}

impl RouteHandler {
    /// Resolve a winning target through the unified navigation entry:
    /// ordered evaluation, dynamic resolution, then validation shared
    /// with edge routing and loop back-edges.
    fn resolve_target(target: &str, ctx: &NodeExecutionContext) -> Option<String> {
        let system = ctx.system_context();
        crate::navigation_resolve::resolve_dynamic_target(target, &ctx.variables, Some(&system))
    }

    async fn execute_inner(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> WorkflowResult<NodeExecutionResult> {
        let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
        let mut vars = HashMap::new();
        for entry in ctx.variables.iter() {
            vars.insert(entry.key().clone(), entry.value().clone());
        }
        // Ordered fan-out shares the edge-routing protocol: conditions in
        // order, default branch as the unconditional tail.
        let conditions = config.get("conditions").and_then(|c| c.as_array());
        let mut entries: Vec<(Option<&str>, &str)> = Vec::new();
        if let Some(conditions) = conditions {
            for condition in conditions {
                let target = condition.get("target_node_id").and_then(|t| t.as_str());
                let (Some(target), Some(expression)) =
                    (target, condition.get("expression").and_then(|e| e.as_str()))
                else {
                    continue;
                };
                entries.push((Some(expression), target));
            }
        }
        if let Some(default) = config
            .get("default_target_node_id")
            .and_then(|v| v.as_str())
        {
            entries.push((None, default));
        }
        let mut next_nodes: Vec<String> = Vec::new();
        if let Some(target) = crate::navigation_resolve::first_matching_target(&entries, &vars) {
            match Self::resolve_target(target, ctx) {
                Some(resolved) => {
                    // Runtime existence check for dynamic targets: static
                    // targets are validated at registration, but a resolved
                    // dynamic id may name no node. Failing here routes the
                    // run through the error branch instead of navigating to
                    // a phantom node that would fail as a graph error.
                    let known = ctx
                        .graph_structure
                        .as_ref()
                        .is_some_and(|graph| graph.nodes.iter().any(|n| n.id == resolved));
                    if crate::validation::route::is_dynamic_target(target) && !known {
                        return Err(crate::error::WorkflowError::CoordinatorError(format!(
                            "ROUTE node '{}' resolved dynamic target '{}' to unknown node '{}'",
                            ctx.node_id, target, resolved
                        )));
                    }
                    next_nodes.push(resolved);
                }
                None => {
                    tracing::warn!(
                        node_id = %ctx.node_id,
                        target,
                        "ROUTE dynamic target did not resolve to a node id; staying without navigation"
                    );
                }
            }
        }

        Ok(NodeExecutionResult::with_next_nodes(
            ctx.input.clone(),
            next_nodes,
        ))
    }
}
