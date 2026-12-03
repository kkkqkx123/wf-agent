//! ROUTE and DECISION routing rules: condition/default target resolution,
//! expression syntax, and default-target duplication checks.

use std::collections::HashSet;

use wf_types::workflow_execution::WorkflowGraphStructure;
use wf_types::ValidationError;

/// Whether the text carries the `${` marker at all, closed or not. Used
/// only to keep malformed dynamic targets distinct from literal ids.
fn has_dynamic_marker(text: &str) -> bool {
    text.contains("${")
}

/// Returns true when the target text carries a closed, non-empty
/// `${...}` reference and resolves at runtime instead of being a literal
/// node id. Shared by the ROUTE validator and handler so static and
/// dynamic targets take different paths. An unclosed marker is not a
/// dynamic target: the validator reports it as malformed, and a literal
/// id that merely contains `${` is never sent down the expression path.
pub fn is_dynamic_target(text: &str) -> bool {
    wf_common::template::scan_variable_spans(text)
        .iter()
        .any(|span| span.closed && !span.path.is_empty())
}

/// ROUTE targets must resolve to real graph nodes: every condition
/// target and the default target are instance-level references.
/// Condition expressions are checked for static syntax (empty, unknown
/// function, arity, unbalanced delimiters); value semantics stay runtime.
/// A ROUTE must declare at least one condition or a default target, and
/// no condition target may duplicate the default target. DECISION nodes
/// declaring the same optional routing fields follow the same target and
/// syntax rules; DECISION nodes without routing stay on edge conditions.
pub(super) fn validate_route_targets(graph: &WorkflowGraphStructure) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    let node_ids: HashSet<&str> = graph.nodes.iter().map(|n| n.id.as_str()).collect();
    for node in &graph.nodes {
        let is_route = node.node_type == "ROUTE";
        let is_decision = node.node_type == "DECISION";
        if !is_route && !is_decision {
            continue;
        }
        // DECISION routing is optional: only validate when the node
        // declares conditions or a default target.
        if is_decision {
            let has_conditions = node
                .inner
                .get("conditions")
                .and_then(|v| v.as_array())
                .is_some_and(|c| !c.is_empty());
            let has_default = node
                .inner
                .get("default_target_node_id")
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.trim().is_empty());
            if !has_conditions && !has_default {
                continue;
            }
        }
        let conditions = node.inner.get("conditions").and_then(|v| v.as_array());
        let has_conditions = conditions.is_some_and(|c| !c.is_empty());
        let default_target = node
            .inner
            .get("default_target_node_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        if !has_conditions && default_target.is_none() {
            // ROUTE always requires routing; DECISION without routing
            // returned early above, so reaching here means DECISION with
            // a partial declaration that still needs a target.
            if node.node_type == "ROUTE" {
                errors.push(ValidationError::new(
                    format!("nodes.{}.config", node.id),
                    format!(
                        "ROUTE node '{}' must define at least one condition or a default_target_node_id",
                        node.id
                    ),
                ));
            }
        }
        if let Some(conditions) = conditions {
            for (idx, condition) in conditions.iter().enumerate() {
                if let Some(expression) = condition.get("expression").and_then(|v| v.as_str()) {
                    if expression.trim().is_empty() {
                        errors.push(ValidationError::new(
                            format!("nodes.{}.config.conditions[{}].expression", node.id, idx),
                            format!(
                                "{} node '{}' has an empty condition expression",
                                node.node_type, node.id
                            ),
                        ));
                    } else if let Err(reason) =
                        wf_core::condition::ConditionEvaluator::validate_syntax(expression)
                    {
                        errors.push(ValidationError::new(
                            format!("nodes.{}.config.conditions[{}].expression", node.id, idx),
                            format!(
                                "{} node '{}' has an invalid condition expression: {}",
                                node.node_type, node.id, reason
                            ),
                        ));
                    }
                }
                if let Some(target) = condition
                    .get("target_node_id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    // Dynamic targets resolve at runtime against the variable
                    // store; only the reference shape is checked here, never
                    // the node existence.
                    if has_dynamic_marker(target) {
                        if !is_dynamic_target(target) {
                            errors.push(ValidationError::new(
                                format!("nodes.{}.config.conditions[{}]", node.id, idx),
                                format!(
                                    "{} node '{}' has an unterminated dynamic target '{}'",
                                    node.node_type, node.id, target
                                ),
                            ));
                        }
                    } else if !node_ids.contains(target) {
                        errors.push(ValidationError::new(
                            format!("nodes.{}.config.conditions[{}]", node.id, idx),
                            format!(
                                "{} node '{}' targets unknown node '{}'",
                                node.node_type, node.id, target
                            ),
                        ));
                    }
                    if Some(target) == default_target {
                        errors.push(ValidationError::new(
                            format!("nodes.{}.config.conditions[{}]", node.id, idx),
                            format!(
                                "{} node '{}' condition target '{}' duplicates the default target; use distinct targets",
                                node.node_type, node.id, target
                            ),
                        ));
                    }
                }
            }
        }
        if let Some(target) = node
            .inner
            .get("default_target_node_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            if has_dynamic_marker(target) {
                if !is_dynamic_target(target) {
                    errors.push(ValidationError::new(
                        format!("nodes.{}.config.default_target_node_id", node.id),
                        format!(
                            "{} node '{}' has an unterminated dynamic default target '{}'",
                            node.node_type, node.id, target
                        ),
                    ));
                }
            } else if !node_ids.contains(target) {
                errors.push(ValidationError::new(
                    format!("nodes.{}.config.default_target_node_id", node.id),
                    format!(
                        "{} node '{}' default target '{}' does not exist in the graph",
                        node.node_type, node.id, target
                    ),
                ));
            }
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_targets_need_a_closed_reference() {
        assert!(is_dynamic_target("${node}"));
        assert!(is_dynamic_target("prefix-${node}-suffix"));
        assert!(!is_dynamic_target("literal-node"));
        assert!(!is_dynamic_target("literal-${unterminated"));
        assert!(!is_dynamic_target("${}"));
        assert!(has_dynamic_marker("literal-${unterminated"));
    }
}
