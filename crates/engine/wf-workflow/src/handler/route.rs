use std::collections::HashMap;

use async_trait::async_trait;
use serde_json::Value;
use wf_core::condition::ConditionEvaluator;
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
    /// Resolve a winning target into a literal node id. Static targets
    /// pass through untouched; dynamic targets (`${...}`) resolve against
    /// the variable store with type preservation, then coerce to text.
    /// Unresolvable targets yield `None` so the caller audits instead of
    /// navigating to a phantom node.
    fn resolve_target(target: &str, ctx: &NodeExecutionContext) -> Option<String> {
        if !crate::validation::route::is_dynamic_target(target) {
            return Some(target.to_string());
        }
        let system = ctx.system_context();
        let value =
            crate::variable::evaluate_expression(target, &ctx.variables, Some(&system)).ok()?;
        match value {
            Value::String(s) if !s.trim().is_empty() => Some(s),
            Value::String(_) => None,
            other => {
                let text = wf_common::template::value_to_display_string(&other);
                if text.trim().is_empty() {
                    None
                } else {
                    Some(text)
                }
            }
        }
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
        if let Some(target) = ConditionEvaluator::first_matching_target(&entries, &vars) {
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
