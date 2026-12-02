use serde_json::json;

use wf_types::node::BaseStaticNode;
use wf_types::node::StaticNodeType;
use wf_types::workflow::{WorkflowDefinition, WorkflowDefinitionType, WorkflowTemplate};
use wf_types::workflow_execution::{VariableDefinition, VariableValueType};

use super::super::{edge, workflow_metadata};

pub const HANDOFF_WORKFLOW_ID: &str = "@standard/agent-handoff";
pub const HANDOFF_START_NODE_ID: &str = "handoff-start";
pub const HANDOFF_SENDER_NODE_ID: &str = "handoff-sender";
pub const HANDOFF_RECEIVER_NODE_ID: &str = "handoff-receiver";
pub const HANDOFF_END_NODE_ID: &str = "handoff-end";
pub const HANDOFF_SHARED_CONTEXT: &str = "handoff-shared";
pub const HANDOFF_FEEDBACK_VARIABLE: &str = "handoff_feedback";
pub const HANDOFF_REVISION_VARIABLE: &str = "needs_revision";
pub const HANDOFF_REVISE_CONDITION: &str = "eq(needs_revision, true)";

fn agent_inline(id: &str, name: &str) -> serde_json::Value {
    json!({
        "id": id,
        "name": name,
        "config": {
            "profile_id": "DEFAULT",
            "max_iterations": 8,
        },
    })
}

fn start_node() -> BaseStaticNode {
    BaseStaticNode {
        id: HANDOFF_START_NODE_ID.into(),
        node_type: StaticNodeType::Start,
        name: Some("Handoff Start".into()),
        description: Some("Entry of the sender-receiver handoff subgraph".into()),
        config: None,
        execution_config: None,
    }
}

fn sender_node() -> BaseStaticNode {
    BaseStaticNode {
        id: HANDOFF_SENDER_NODE_ID.into(),
        node_type: StaticNodeType::AgentLoop,
        name: Some("Handoff Sender".into()),
        description: Some("Draft an answer reading shared history and revision feedback".into()),
        config: Some(json!({
            "inline_definition": agent_inline(
                "@standard/agent-handoff-sender",
                "Handoff Sender",
            ),
            "message_inputs": [
                {
                    "source_context_id": HANDOFF_SHARED_CONTEXT,
                    "internal_name": "context",
                    "include_history": true,
                },
            ],
            "message_outputs": [
                {
                    "internal_name": "context",
                    "target_context_id": HANDOFF_SHARED_CONTEXT,
                    "output_mode": "append",
                },
            ],
        })),
        execution_config: None,
    }
}

fn receiver_node() -> BaseStaticNode {
    BaseStaticNode {
        id: HANDOFF_RECEIVER_NODE_ID.into(),
        node_type: StaticNodeType::AgentLoop,
        name: Some("Handoff Receiver".into()),
        description: Some("Review the latest delivery and request a revision when needed".into()),
        config: Some(json!({
            "inline_definition": agent_inline(
                "@standard/agent-handoff-receiver",
                "Handoff Receiver",
            ),
            "message_inputs": [
                {
                    "source_context_id": HANDOFF_SHARED_CONTEXT,
                    "internal_name": "context",
                    "include_history": true,
                },
            ],
            "message_outputs": [
                {
                    "internal_name": "context",
                    "target_context_id": HANDOFF_SHARED_CONTEXT,
                    "output_mode": "append",
                },
            ],
        })),
        execution_config: None,
    }
}

fn end_node() -> BaseStaticNode {
    BaseStaticNode {
        id: HANDOFF_END_NODE_ID.into(),
        node_type: StaticNodeType::End,
        name: Some("Handoff End".into()),
        description: Some("Accepted delivery leaves the handoff subgraph".into()),
        config: None,
        execution_config: None,
    }
}

fn conditional_edge(
    id: &str,
    source: &str,
    target: &str,
    condition: &str,
) -> wf_types::workflow::Edge {
    wf_types::workflow::Edge {
        id: id.into(),
        source_node_id: source.into(),
        target_node_id: target.into(),
        r#type: wf_types::workflow::EdgeType::Conditional,
        condition: Some(condition.into()),
        label: None,
        description: None,
        weight: None,
        metadata: None,
        error_route: None,
    }
}

pub fn create_handoff_workflow() -> WorkflowTemplate {
    let t = wf_common::now();
    WorkflowTemplate {
        id: HANDOFF_WORKFLOW_ID.into(),
        name: "Agent Handoff Workflow".into(),
        description: "Reusable sender-receiver handoff: delivery forward plus revision back edge bounded by the revisit budget".into(),
        definition: WorkflowDefinition {
            id: HANDOFF_WORKFLOW_ID.into(),
            name: "Agent Handoff Workflow".into(),
            description: Some(
                "Sender drafts, receiver reviews; a revision request routes back to the sender, acceptance leaves through the end node"
                    .into(),
            ),
            r#type: Some(WorkflowDefinitionType::Dependent),
            version: Some("1.0.0".into()),
            nodes: vec![start_node(), sender_node(), receiver_node(), end_node()],
            edges: vec![
                edge(
                    "e-handoff-start-to-sender",
                    HANDOFF_START_NODE_ID,
                    HANDOFF_SENDER_NODE_ID,
                ),
                edge(
                    "e-handoff-sender-to-receiver",
                    HANDOFF_SENDER_NODE_ID,
                    HANDOFF_RECEIVER_NODE_ID,
                ),
                conditional_edge(
                    "e-handoff-receiver-to-sender",
                    HANDOFF_RECEIVER_NODE_ID,
                    HANDOFF_SENDER_NODE_ID,
                    HANDOFF_REVISE_CONDITION,
                ),
                edge(
                    "e-handoff-receiver-to-end",
                    HANDOFF_RECEIVER_NODE_ID,
                    HANDOFF_END_NODE_ID,
                ),
            ],
            config: None,
            variables: Some(vec![
                VariableDefinition {
                    name: HANDOFF_REVISION_VARIABLE.into(),
                    value: serde_json::Value::Bool(false),
                    r#type: Some(VariableValueType::Boolean),
                    properties: None,
                    element_type: None,
                    scope: None,
                    readonly: None,
                    required: None,
                    metadata: None,
                },
                VariableDefinition {
                    name: HANDOFF_FEEDBACK_VARIABLE.into(),
                    value: serde_json::Value::String(String::new()),
                    r#type: Some(VariableValueType::String),
                    properties: None,
                    element_type: None,
                    scope: None,
                    readonly: None,
                    required: None,
                    metadata: None,
                },
            ]),
            input_strict: None,
            triggered_subworkflow_config: None,
            metadata: Some(workflow_metadata(&[
                "handoff",
                "agent",
                "cycle",
                "predefined",
            ])),
            available_tools: None,
            created_at: t,
            updated_at: t,
            hooks: None,
            layout: None,
        },
        template_category: Some("system".into()),
        template_tags: Some(vec!["handoff".into(), "agent".into(), "cycle".into()]),
        is_public: Some(true),
        enabled: Some(true),
        is_system: Some(true),
        is_published: Some(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_chains_sender_and_receiver_with_revision_back_edge() {
        let template = create_handoff_workflow();
        assert_eq!(template.id, HANDOFF_WORKFLOW_ID);
        assert_eq!(template.definition.nodes.len(), 4);
        assert_eq!(template.definition.edges.len(), 4);
        let back = template
            .definition
            .edges
            .iter()
            .find(|e| {
                e.source_node_id == HANDOFF_RECEIVER_NODE_ID
                    && e.target_node_id == HANDOFF_SENDER_NODE_ID
            })
            .expect("revision back edge present");
        assert_eq!(back.condition.as_deref(), Some(HANDOFF_REVISE_CONDITION));
        let forward = template
            .definition
            .edges
            .iter()
            .find(|e| {
                e.source_node_id == HANDOFF_RECEIVER_NODE_ID
                    && e.target_node_id == HANDOFF_END_NODE_ID
            })
            .expect("acceptance edge present");
        assert!(forward.condition.is_none());
    }

    #[test]
    fn handoff_message_io_declares_history_and_append() {
        let template = create_handoff_workflow();
        for node_id in [HANDOFF_SENDER_NODE_ID, HANDOFF_RECEIVER_NODE_ID] {
            let node = template
                .definition
                .nodes
                .iter()
                .find(|n| n.id == node_id)
                .expect("handoff agent present");
            let config = node.config.as_ref().expect("agent config present");
            let inputs = config
                .get("message_inputs")
                .and_then(|v| v.as_array())
                .expect("message inputs present");
            assert!(inputs.iter().any(|e| e
                .get("include_history")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)));
            let outputs = config
                .get("message_outputs")
                .and_then(|v| v.as_array())
                .expect("message outputs present");
            assert!(outputs.iter().any(|e| e
                .get("output_mode")
                .and_then(|v| v.as_str())
                .is_some_and(|m| m.eq_ignore_ascii_case("append"))));
        }
    }

    #[test]
    fn handoff_variables_cover_revision_and_feedback() {
        let template = create_handoff_workflow();
        let names: Vec<&str> = template
            .definition
            .variables
            .as_ref()
            .expect("variables present")
            .iter()
            .map(|v| v.name.as_str())
            .collect();
        assert!(names.contains(&HANDOFF_REVISION_VARIABLE));
        assert!(names.contains(&HANDOFF_FEEDBACK_VARIABLE));
    }
}
