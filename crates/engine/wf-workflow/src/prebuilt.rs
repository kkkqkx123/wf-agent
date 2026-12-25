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
/// loop, a human confirmation gate, an execute agent loop, a deterministic
/// mechanical-gate script node, and a read-only reviewer agent loop for
/// acceptance. All node types already exist; the loop-backs are ordinary
/// conditional edges, no new interruption machinery.
///
/// Edge order is load-bearing: routing takes the first matching outgoing
/// edge and an unconditional edge matches immediately, so every
/// conditional edge from a node precedes that node's default edge.
/// Defaults are fail-closed: a design the user did not explicitly
/// approve returns to the design loop instead of reaching execution,
/// failed gates return to execution without running the semantic
/// review, and any verdict other than an explicit pass with passing
/// gates returns to execution instead of ending the workflow.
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
                    "prompt": "Review the design plan at ${plan_path} produced by the design loop. Reply with exactly 'approve' to start implementation; any other reply sends the plan back for revision.",
                    "operation_type": "update_variables",
                    "variables": [
                        {"variable_name": "design_approved", "expression": "{{input}}"},
                    ],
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
                "gates",
                "gates",
                "SCRIPT",
                json!({
                    "script_name": "dev-workflow-gates",
                    "risk": "medium",
                    "executor": "shell",
                    "template": "true",
                }),
            ),
            node_with_name(
                "accept",
                "accept",
                "AGENT_LOOP",
                json!({
                    "agent_loop_id": "prebuilt-dev-review",
                }),
            ),
            node_with_name("end", "end", "END", json!({})),
        ],
        edges: vec![
            edge("e-start-design", "start", "design"),
            edge("e-design-confirm", "design", "confirm"),
            WorkflowEdge {
                id: "e-confirm-execute".to_string(),
                source_node_id: "confirm".to_string(),
                target_node_id: "execute".to_string(),
                r#type: EdgeType::Conditional,
                condition: Some("eq(design_approved,'approve')".to_string()),
                label: None,
                description: Some("User approved the design plan".to_string()),
                error_route: None,
            },
            edge("e-confirm-design", "confirm", "design"),
            edge("e-execute-gates", "execute", "gates"),
            WorkflowEdge {
                id: "e-gates-execute".to_string(),
                source_node_id: "gates".to_string(),
                target_node_id: "execute".to_string(),
                r#type: EdgeType::Conditional,
                condition: Some("eq(gates_passed,false)".to_string()),
                label: None,
                description: Some("Mechanical gate failed; return to execution".to_string()),
                error_route: None,
            },
            edge("e-gates-accept", "gates", "accept"),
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
            WorkflowEdge {
                id: "e-accept-end".to_string(),
                source_node_id: "accept".to_string(),
                target_node_id: "end".to_string(),
                r#type: EdgeType::Conditional,
                condition: Some("and(eq(verdict,'pass'),eq(gates_passed,true))".to_string()),
                label: None,
                description: Some("Acceptance passed with all gates green".to_string()),
                error_route: None,
            },
            edge("e-accept-execute", "accept", "execute"),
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
        assert_eq!(graph.nodes.len(), 7);
        let conditionals = graph
            .edges
            .iter()
            .filter(|e| e.r#type == EdgeType::Conditional)
            .count();
        assert_eq!(conditionals, 4);
        let accept = graph
            .nodes
            .iter()
            .find(|n| n.id == "accept")
            .expect("accept node present");
        assert_eq!(accept.node_type, "AGENT_LOOP");
        let gates = graph
            .nodes
            .iter()
            .find(|n| n.id == "gates")
            .expect("gates node present");
        assert_eq!(gates.node_type, "SCRIPT");
        // Routing is first-match in edge order with an unconditional edge
        // matching immediately, so from every branching node the
        // conditional edges must precede the default edge.
        for source in ["confirm", "gates", "accept"] {
            let targets: Vec<&str> = graph
                .edges
                .iter()
                .filter(|e| e.source_node_id == source)
                .map(|e| e.target_node_id.as_str())
                .collect();
            let default_at = graph
                .edges
                .iter()
                .position(|e| e.source_node_id == source && e.r#type == EdgeType::Default)
                .expect("branching node keeps a default edge");
            let conditional_at = graph
                .edges
                .iter()
                .position(|e| e.source_node_id == source && e.r#type == EdgeType::Conditional)
                .expect("branching node keeps a conditional edge");
            assert!(
                conditional_at < default_at,
                "{source}: conditional edges precede the default edge, got {targets:?}"
            );
        }
        let accept_targets: Vec<&str> = graph
            .edges
            .iter()
            .filter(|e| e.source_node_id == "accept")
            .map(|e| e.target_node_id.as_str())
            .collect();
        assert_eq!(accept_targets, vec!["design", "end", "execute"]);
    }
}
