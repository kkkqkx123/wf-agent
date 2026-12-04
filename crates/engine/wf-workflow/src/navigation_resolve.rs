//! Unified navigation resolution for graph execution.
//!
//! Outgoing edge conditions, ROUTE/DECISION direct routing and loop
//! back-edges share one evaluation and validation entry. Handler-proposed
//! hops pass the same existence check, and extension nodes request jumps
//! declaratively instead of stitching identifiers by hand.

use std::collections::HashMap;

use serde_json::Value;
use wf_types::workflow_execution::WorkflowGraphStructure;

use crate::error::{WorkflowError, WorkflowResult};

/// Ordered condition entries: `Some(expression)` candidates in order with
/// an optional unconditional tail (`None`).
pub fn first_matching_target<'a>(
    entries: &[(Option<&str>, &'a str)],
    context: &HashMap<String, Value>,
) -> Option<&'a str> {
    wf_core::condition::ConditionEvaluator::first_matching_target(entries, context)
}

/// Whether a target resolves at runtime instead of naming a literal node.
pub fn is_dynamic_target(target: &str) -> bool {
    crate::validation::route::is_dynamic_target(target)
}

/// Resolve a possibly-dynamic target against the variable store. Static
/// targets pass through untouched; dynamic targets evaluate with type
/// preservation and coerce to text. Unresolvable targets yield `None` so
/// the caller audits instead of navigating to a phantom node.
pub fn resolve_dynamic_target(
    target: &str,
    variables: &crate::variable::VariableStore,
    system: Option<&wf_execution_shared::context::SystemContext>,
) -> Option<String> {
    if !is_dynamic_target(target) {
        return Some(target.to_string());
    }
    let value = crate::variable::evaluate_expression(target, variables, system).ok()?;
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

/// Whether a node id exists in the graph.
pub fn node_exists(graph: &WorkflowGraphStructure, node_id: &str) -> bool {
    graph.nodes.iter().any(|n| n.id == node_id)
}

/// Validate a navigation hop: unknown ids fail as routing errors and emit
/// a ghost-node audit. The caller routes the failure through the error
/// branch instead of advancing.
pub fn validate_hop(graph: &WorkflowGraphStructure, node_id: &str) -> WorkflowResult<()> {
    if node_exists(graph, node_id) {
        return Ok(());
    }
    tracing::warn!(
        target = node_id,
        "navigation hop points at an unknown node; treating as a routing failure"
    );
    Err(WorkflowError::CoordinatorError(format!(
        "navigation target '{node_id}' does not exist in the graph"
    )))
}

/// Declarative jump request for extension nodes: express the desired
/// target and let the engine resolve and validate it through the unified
/// entry. Rejections surface as routing errors for the error branch.
pub fn request_jump(
    graph: &WorkflowGraphStructure,
    desired: &str,
    variables: &crate::variable::VariableStore,
    system: Option<&wf_execution_shared::context::SystemContext>,
) -> WorkflowResult<String> {
    let resolved = resolve_dynamic_target(desired, variables, system).ok_or_else(|| {
        WorkflowError::CoordinatorError(format!(
            "jump request '{desired}' did not resolve to a node id"
        ))
    })?;
    validate_hop(graph, &resolved)?;
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dashmap::DashMap;
    use std::sync::Arc;

    fn graph_with(nodes: &[&str]) -> WorkflowGraphStructure {
        WorkflowGraphStructure {
            nodes: nodes
                .iter()
                .map(|id| wf_types::workflow_execution::WorkflowNode {
                    id: id.to_string(),
                    name: None,
                    node_type: "VARIABLE".to_string(),
                    inner: Value::Null,
                })
                .collect(),
            edges: vec![],
            start_node_id: None,
            end_node_ids: vec![],
            error_default: None,
        }
    }

    #[test]
    fn static_targets_pass_through() {
        let vars = Arc::new(DashMap::new());
        assert_eq!(
            resolve_dynamic_target("next", &vars, None).expect("static"),
            "next"
        );
        assert!(node_exists(&graph_with(&["a", "b"]), "a"));
        assert!(!node_exists(&graph_with(&["a"]), "ghost"));
        assert!(validate_hop(&graph_with(&["a"]), "a").is_ok());
        assert!(validate_hop(&graph_with(&["a"]), "ghost").is_err());
    }

    #[test]
    fn first_match_wins_with_unconditional_tail() {
        let mut ctx = HashMap::new();
        ctx.insert("flag".to_string(), Value::Bool(true));
        let entries: Vec<(Option<&str>, &str)> = vec![(Some("flag == false"), "no"), (None, "yes")];
        assert_eq!(first_matching_target(&entries, &ctx), Some("yes"));
    }

    #[test]
    fn jump_request_rejects_unknown_nodes() {
        let vars = Arc::new(DashMap::new());
        let graph = graph_with(&["a"]);
        assert_eq!(request_jump(&graph, "a", &vars, None).expect("known"), "a");
        assert!(request_jump(&graph, "ghost", &vars, None).is_err());
    }
}
