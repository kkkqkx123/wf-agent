//! Merge strategy config rules: per-write override names.
//!
//! The strategy vocabulary lives in `crate::variable`; this module only
//! checks the spelling at graph registration time. VARIABLE nodes use the
//! key as a per-write override; any other node type may use it to merge
//! multiple incoming edge outputs instead of the default source-keyed
//! package. Declaration defaults (typed declaration field) are checked
//! at request time by the lifecycle coordinator, since declarations
//! travel outside the graph.

use wf_types::ValidationError;

/// Returns true when the target text is dynamic (carries a `${...}`
/// variable reference) rather than a literal node id. Shared by the ROUTE
/// validator and handler so static and dynamic targets take different
/// paths. Detection stays on the variable-reference marker on purpose:
/// operator-shaped literal ids (for example `my-node`) must keep
/// validating and executing as literals.
pub fn is_dynamic_target(text: &str) -> bool {
    text.contains("${")
}

/// Any node may declare a `merge_strategy`: a per-write override on
/// VARIABLE nodes, a fan-in assembly rule on other node types. Unknown
/// names are rejected here; missing means the historical behavior.
pub(super) fn validate_merge_strategy_configs(
    graph: &wf_types::workflow_execution::WorkflowGraphStructure,
) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    for node in &graph.nodes {
        let Some(raw) = node
            .inner
            .get(crate::variable::MERGE_STRATEGY_CONFIG_KEY)
            .and_then(|v| v.as_str())
        else {
            continue;
        };
        if let Err(reason) = crate::variable::parse_merge_strategy(Some(raw)) {
            errors.push(ValidationError::new(
                format!("nodes.{}.config.merge_strategy", node.id),
                format!(
                    "node '{}' has an invalid merge strategy: {}",
                    node.id, reason
                ),
            ));
        }
    }
    errors
}
