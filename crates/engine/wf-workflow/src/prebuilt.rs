//! Prebuilt agent assembly from existing node types.
//!
//! The standard assembly (agent loop plus tool approval plus context
//! handling) is a graph template with default configs, not a new engine
//! primitive. Approval reuses the tool approval policy, human input reuses
//! the human interaction node, and the template versions with the graph:
//! it can be decomposed into an ordinary graph and evolved independently.

use serde_json::{json, Value};
use wf_types::workflow::EdgeType;
use wf_types::workflow_execution::{WorkflowEdge, WorkflowGraphStructure, WorkflowNode};

fn node(id: &str, node_type: &str, inner: Value) -> WorkflowNode {
    WorkflowNode {
        id: id.to_string(),
        name: Some(id.to_string()),
        node_type: node_type.to_string(),
        inner,
    }
}

fn edge(id: &str, source: &str, target: &str) -> WorkflowEdge {
    WorkflowEdge {
        id: id.to_string(),
        source_node_id: source.to_string(),
        target_node_id: target.to_string(),
        r#type: EdgeType::Default,
        condition: None,
        label: None,
        description: None,
        error_route: None,
    }
}

/// Build the standard agent assembly: START -> AGENT_LOOP -> END with a
/// default agent loop config that leaves tool approval and context
/// handling to the existing policies. The graph is an ordinary graph:
/// callers store, audit and decompose it like any hand-built equivalent.
pub fn prebuilt_agent_graph(name: &str) -> WorkflowGraphStructure {
    let _ = name;
    WorkflowGraphStructure {
        nodes: vec![
            node("start", "START", json!({})),
            node(
                "agent",
                "AGENT_LOOP",
                json!({
                    "agent_loop_id": "prebuilt-default",
                }),
            ),
            node("end", "END", json!({})),
        ],
        edges: vec![
            edge("e-start-agent", "start", "agent"),
            edge("e-agent-end", "agent", "end"),
        ],
        start_node_id: Some("start".to_string()),
        end_node_ids: vec!["end".to_string()],
        error_default: None,
    }
}

/// Build the review-flavored assembly: an agent loop followed by an
/// explicit human interaction node for approval, then END. Approval and
/// interaction reuse the existing nodes, no new interruption machinery.
pub fn prebuilt_agent_with_review_graph() -> WorkflowGraphStructure {
    WorkflowGraphStructure {
        nodes: vec![
            node("start", "START", json!({})),
            node(
                "agent",
                "AGENT_LOOP",
                json!({
                    "agent_loop_id": "prebuilt-default",
                }),
            ),
            node(
                "review",
                "USER_INTERACTION",
                json!({
                    "prompt": "Review the agent draft and approve continuation.",
                    "operation_type": "update_variables",
                }),
            ),
            node("end", "END", json!({})),
        ],
        edges: vec![
            edge("e-start-agent", "start", "agent"),
            edge("e-agent-review", "agent", "review"),
            edge("e-review-end", "review", "end"),
        ],
        start_node_id: Some("start".to_string()),
        end_node_ids: vec!["end".to_string()],
        error_default: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prebuilt_graph_validates_and_decomposes() {
        let graph = prebuilt_agent_graph("support");
        assert!(crate::validation::GraphValidator::validate(graph.clone()).is_ok());
        assert_eq!(graph.nodes.len(), 3);
        let review = prebuilt_agent_with_review_graph();
        assert!(crate::validation::GraphValidator::validate(review.clone()).is_ok());
        assert!(review
            .nodes
            .iter()
            .any(|n| n.node_type == "USER_INTERACTION"));
    }
}
