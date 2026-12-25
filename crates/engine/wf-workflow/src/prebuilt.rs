//! Prebuilt agent assembly from existing node types.
//!
//! The standard assembly is a graph template with default configs, not a
//! new engine primitive. Approval reuses the tool approval policy, human
//! input reuses the human interaction node, and the template versions with
//! the graph: it can be decomposed into an ordinary graph and evolved
//! independently.

use serde_json::{json, Value};
use wf_types::workflow::EdgeType;
use wf_types::workflow_execution::{WorkflowEdge, WorkflowGraphStructure, WorkflowNode};

fn node_with_name(id: &str, name: &str, node_type: &str, inner: Value) -> WorkflowNode {
    WorkflowNode {
        id: id.to_string(),
        name: Some(name.to_string()),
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
/// The name labels the agent node; an empty name keeps the node id label.
pub fn prebuilt_agent_graph(name: &str) -> WorkflowGraphStructure {
    let agent_name = if name.trim().is_empty() {
        "agent".to_string()
    } else {
        name.trim().to_string()
    };
    WorkflowGraphStructure {
        nodes: vec![
            node_with_name("start", "start", "START", json!({})),
            node_with_name(
                "agent",
                &agent_name,
                "AGENT_LOOP",
                json!({
                    "agent_loop_id": "prebuilt-default",
                }),
            ),
            node_with_name("end", "end", "END", json!({})),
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
            node_with_name("start", "start", "START", json!({})),
            node_with_name(
                "agent",
                "agent",
                "AGENT_LOOP",
                json!({
                    "agent_loop_id": "prebuilt-default",
                }),
            ),
            node_with_name(
                "review",
                "review",
                "USER_INTERACTION",
                json!({
                    "prompt": "Review the agent draft and approve continuation.",
                    "operation_type": "update_variables",
                }),
            ),
            node_with_name("end", "end", "END", json!({})),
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

/// Build the design-execute-accept dev workflow assembly: a design agent
/// loop, an optional human confirmation gate, an execute agent loop, and a
/// script acceptance node, with conditional loop-back edges for rework
/// (back to execute) and redesign (back to design). All node types already
/// exist; the loop-backs are ordinary conditional edges, no new
/// interruption machinery.
pub fn prebuilt_dev_workflow_graph() -> WorkflowGraphStructure {
    WorkflowGraphStructure {
        nodes: vec![
            node_with_name("start", "start", "START", json!({})),
            node_with_name(
                "design",
                "design",
                "AGENT_LOOP",
                json!({
                    "agent_loop_id": "prebuilt-dev-design",
                }),
            ),
            node_with_name(
                "confirm",
                "confirm",
                "USER_INTERACTION",
                json!({
                    "prompt": "Review the design plan and approve implementation.",
                    "operation_type": "update_variables",
                }),
            ),
            node_with_name(
                "execute",
                "execute",
                "AGENT_LOOP",
                json!({
                    "agent_loop_id": "prebuilt-dev-execute",
                }),
            ),
            node_with_name(
                "accept",
                "accept",
                "SCRIPT",
                json!({
                    "script_id": "prebuilt-dev-acceptance",
                }),
            ),
            node_with_name("end", "end", "END", json!({})),
        ],
        edges: vec![
            edge("e-start-design", "start", "design"),
            edge("e-design-confirm", "design", "confirm"),
            edge("e-confirm-execute", "confirm", "execute"),
            edge("e-execute-accept", "execute", "accept"),
            edge("e-accept-end", "accept", "end"),
            WorkflowEdge {
                id: "e-accept-rework".to_string(),
                source_node_id: "accept".to_string(),
                target_node_id: "execute".to_string(),
                r#type: EdgeType::Conditional,
                condition: Some("eq(verdict,'rework')".to_string()),
                label: None,
                description: Some("Acceptance found gaps; retry execution".to_string()),
                error_route: None,
            },
            WorkflowEdge {
                id: "e-accept-redesign".to_string(),
                source_node_id: "accept".to_string(),
                target_node_id: "design".to_string(),
                r#type: EdgeType::Conditional,
                condition: Some("eq(verdict,'redesign')".to_string()),
                label: None,
                description: Some("Direction drifted; redo the design".to_string()),
                error_route: None,
            },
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

    #[test]
    fn dev_workflow_graph_validates_with_loop_backs() {
        let graph = prebuilt_dev_workflow_graph();
        assert!(crate::validation::GraphValidator::validate(graph.clone()).is_ok());
        assert_eq!(graph.nodes.len(), 6);
        let loop_backs = graph
            .edges
            .iter()
            .filter(|e| e.r#type == EdgeType::Conditional)
            .count();
        assert_eq!(loop_backs, 2);
        assert!(graph
            .nodes
            .iter()
            .any(|n| n.node_type == "SCRIPT" && n.id == "accept"));
    }
}
