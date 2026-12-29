use std::collections::HashMap;

use serde_json::json;

use wf_types::agent::{AgentConfig, AgentDefinition};
use wf_types::node::BaseStaticNode;
use wf_types::node::StaticNodeType;
use wf_types::tool::AvailableTools;
use wf_types::workflow::{WorkflowDefinition, WorkflowDefinitionType, WorkflowTemplate};
use wf_types::workflow_execution::{VariableDefinition, VariableValueType};

use crate::embedded_assets;

pub use crate::predefined::agent_prompts::HANDOFF_RECEIVER_PROMPT_KEY as HANDOFF_RECEIVER_AGENT_PROMPT_KEY;
pub use crate::predefined::agent_prompts::HANDOFF_SENDER_PROMPT_KEY as HANDOFF_SENDER_AGENT_PROMPT_KEY;
use crate::predefined::agent_prompts::{HANDOFF_RECEIVER_PROMPT_KEY, HANDOFF_SENDER_PROMPT_KEY};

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

pub const HANDOFF_SENDER_AGENT_ID: &str = "@standard/agent-handoff-sender";
pub const HANDOFF_RECEIVER_AGENT_ID: &str = "@standard/agent-handoff-receiver";

const HANDOFF_AGENT_PROFILE_ID: &str = "DEFAULT";
const HANDOFF_AGENT_MAX_ITERATIONS: u32 = 8;

pub fn handoff_default_tools() -> Vec<String> {
    vec!["attempt_completion".to_string()]
}

pub fn handoff_sender_inline_definition() -> AgentDefinition {
    handoff_sender_inline_definition_with_prompt(None)
}

pub fn handoff_sender_inline_definition_with_prompt(
    system_prompt: Option<String>,
) -> AgentDefinition {
    handoff_sender_inline_definition_with_tools(system_prompt, &handoff_default_tools())
}

pub fn handoff_sender_inline_definition_with_tools(
    system_prompt: Option<String>,
    tools: &[String],
) -> AgentDefinition {
    handoff_inline_definition(
        HANDOFF_SENDER_AGENT_ID,
        "Handoff Sender",
        system_prompt.unwrap_or_else(|| {
            embedded_assets::agent_prompt(HANDOFF_SENDER_PROMPT_KEY).to_string()
        }),
        tools,
    )
}

pub fn handoff_receiver_inline_definition() -> AgentDefinition {
    handoff_receiver_inline_definition_with_prompt(None)
}

pub fn handoff_receiver_inline_definition_with_prompt(
    system_prompt: Option<String>,
) -> AgentDefinition {
    handoff_receiver_inline_definition_with_tools(system_prompt, &handoff_default_tools())
}

pub fn handoff_receiver_inline_definition_with_tools(
    system_prompt: Option<String>,
    tools: &[String],
) -> AgentDefinition {
    handoff_inline_definition(
        HANDOFF_RECEIVER_AGENT_ID,
        "Handoff Receiver",
        system_prompt.unwrap_or_else(|| {
            embedded_assets::agent_prompt(HANDOFF_RECEIVER_PROMPT_KEY).to_string()
        }),
        tools,
    )
}

fn handoff_inline_definition(
    id: &str,
    name: &str,
    system_prompt: String,
    tools: &[String],
) -> AgentDefinition {
    let available = tools.to_vec();
    let initial = tools.to_vec();
    AgentDefinition {
        revision: 0,
        id: id.into(),
        name: name.into(),
        description: Some("Sender-receiver handoff participant with a closed toolset".into()),
        version: Some("1.0.0".into()),
        config: Some(AgentConfig {
            profile_id: Some(HANDOFF_AGENT_PROFILE_ID.into()),
            system_prompt: Some(system_prompt),
            max_iterations: Some(HANDOFF_AGENT_MAX_ITERATIONS),
            max_execution_time: None,
            max_retries: None,
            execution_timeout: None,
            max_pause_duration: None,
            token_limit: None,
            token_warning_threshold: None,
            enable_token_tracking: None,
            available_tools: Some(AvailableTools {
                available,
                initial: Some(initial),
                discoverable: None,
                enable_general_tool: Some(false),
                hidden: None,
                require_approval: None,
                allowed_workflows: None,
            }),
            system_prompt_template_id: None,
            system_prompt_template_variables: None,
            initial_messages: None,
            stream: Some(false),
            tool_call_protocol: Some("native".into()),
            hooks: None,
            checkpoint: None,
            context_schema: None,
            context_strict: None,
            action_policy: None,
            decision_policy: None,
            dynamic_context: None,
        }),
        metadata: None,
        created_at: wf_common::now(),
        updated_at: wf_common::now(),
    }
}

fn start_node() -> BaseStaticNode {
    BaseStaticNode { references: Vec::new(),
        id: HANDOFF_START_NODE_ID.into(),
        node_type: StaticNodeType::Start,
        name: Some("Handoff Start".into()),
        description: Some(
            "Entry of the sender-receiver handoff subgraph; the workflow input carries the original task and seeds the first sender run, revision rounds are seeded from the predecessor output plus shared history"
                .into(),
        ),
        config: None,
        execution_config: None,
    }
}

fn agent_node(
    node_id: &str,
    name: &str,
    description: &str,
    inline: &AgentDefinition,
) -> BaseStaticNode {
    let inline = serde_json::to_value(inline).expect("inline definition serializes");
    BaseStaticNode {
        references: Vec::new(),
        id: node_id.into(),
        node_type: StaticNodeType::AgentLoop,
        name: Some(name.into()),
        description: Some(description.into()),
        config: Some(json!({
            "inline_definition": inline,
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

fn sender_node_with_definition(inline: &AgentDefinition) -> BaseStaticNode {
    agent_node(
        HANDOFF_SENDER_NODE_ID,
        "Handoff Sender",
        "Run the caller supplied sender participant seeded from shared history and the injected handoff message; report through the completion signal",
        inline,
    )
}

fn receiver_node_with_definition(inline: &AgentDefinition) -> BaseStaticNode {
    agent_node(
        HANDOFF_RECEIVER_NODE_ID,
        "Handoff Receiver",
        "Run the caller supplied receiver participant seeded from shared history and the injected delivery; record the revision verdict through the completion signal",
        inline,
    )
}

fn end_node() -> BaseStaticNode {
    BaseStaticNode { references: Vec::new(),
        id: HANDOFF_END_NODE_ID.into(),
        node_type: StaticNodeType::End,
        name: Some("Handoff End".into()),
        description: Some(
            "Accepted delivery leaves the handoff subgraph; the node output carries the receiver accepted result"
                .into(),
        ),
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

fn variable_metadata(description: &str) -> Option<HashMap<String, serde_json::Value>> {
    Some(HashMap::from([(
        "description".to_string(),
        serde_json::Value::String(description.to_string()),
    )]))
}

pub fn create_handoff_workflow() -> WorkflowTemplate {
    create_handoff_workflow_with_prompts(None, None)
}

pub fn create_handoff_workflow_with_prompts(
    sender_prompt: Option<String>,
    receiver_prompt: Option<String>,
) -> WorkflowTemplate {
    let tools = handoff_default_tools();
    create_handoff_workflow_with_prompts_and_tools(sender_prompt, receiver_prompt, &tools)
}

pub fn create_handoff_workflow_with_prompts_and_tools(
    sender_prompt: Option<String>,
    receiver_prompt: Option<String>,
    tools: &[String],
) -> WorkflowTemplate {
    create_handoff_workflow_with_prompts_and_toolsets(sender_prompt, receiver_prompt, tools, tools)
}

pub fn create_handoff_workflow_with_prompts_and_toolsets(
    sender_prompt: Option<String>,
    receiver_prompt: Option<String>,
    sender_tools: &[String],
    receiver_tools: &[String],
) -> WorkflowTemplate {
    let sender = handoff_sender_inline_definition_with_tools(sender_prompt, sender_tools);
    let receiver = handoff_receiver_inline_definition_with_tools(receiver_prompt, receiver_tools);
    create_handoff_workflow_with_participants(&sender, &receiver)
}

pub fn create_handoff_workflow_with_participants(
    sender: &AgentDefinition,
    receiver: &AgentDefinition,
) -> WorkflowTemplate {
    let t = wf_common::now();
    WorkflowTemplate {
        id: HANDOFF_WORKFLOW_ID.into(),
        name: "Agent Handoff Workflow".into(),
        description: "Reusable sender-receiver handoff coordination: caller supplied participants, delivery forward plus revision back edge bounded by the revisit budget; subgraph-only, the workflow input carries the task".into(),
        definition: WorkflowDefinition { revision: 0,
            id: HANDOFF_WORKFLOW_ID.into(),
            name: "Agent Handoff Workflow".into(),
            description: Some(
                "Caller supplied sender and receiver each run bounded from shared history and the injected handoff message; a revision request routes back to the sender, acceptance leaves through the end node. The caller bounds the back edge with the revisit budget and the parent subgraph timeout"
                    .into(),
            ),
            r#type: Some(WorkflowDefinitionType::Dependent),
            version: Some("1.0.0".into()),
            nodes: vec![
                start_node(),
                sender_node_with_definition(sender),
                receiver_node_with_definition(receiver),
                end_node(),
            ],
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
                    merge_strategy: None,
                    name: HANDOFF_REVISION_VARIABLE.into(),
                    value: serde_json::Value::Bool(false),
                    r#type: Some(VariableValueType::Boolean),
                    properties: None,
                    element_type: None,
                    scope: None,
                    readonly: None,
                    required: None,
                    metadata: variable_metadata(
                        "Revision verdict written by the receiver through the completion signal; true routes back to the sender",
                    ),
                },
                VariableDefinition {
                    merge_strategy: None,
                    name: HANDOFF_FEEDBACK_VARIABLE.into(),
                    value: serde_json::Value::String(String::new()),
                    r#type: Some(VariableValueType::String),
                    properties: None,
                    element_type: None,
                    scope: None,
                    readonly: None,
                    required: None,
                    metadata: variable_metadata(
                        "Actionable revision feedback written by the receiver and read by the sender on the next round",
                    ),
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

    fn agent_definition_of(template: &WorkflowTemplate, node_id: &str) -> AgentDefinition {
        let node = template
            .definition
            .nodes
            .iter()
            .find(|n| n.id == node_id)
            .expect("handoff agent present");
        let inline = node
            .config
            .as_ref()
            .expect("agent config present")
            .get("inline_definition")
            .expect("inline definition present")
            .clone();
        serde_json::from_value(inline).expect("inline definition decodes")
    }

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

    #[test]
    fn handoff_inline_definitions_stay_typed_and_closed() {
        let template = create_handoff_workflow();
        for node_id in [HANDOFF_SENDER_NODE_ID, HANDOFF_RECEIVER_NODE_ID] {
            let definition = agent_definition_of(&template, node_id);
            let config = definition.config.expect("agent config present");
            assert_eq!(config.profile_id.as_deref(), Some(HANDOFF_AGENT_PROFILE_ID));
            assert_eq!(config.max_iterations, Some(HANDOFF_AGENT_MAX_ITERATIONS));
            let prompt = config.system_prompt.expect("system prompt present");
            assert!(!prompt.trim().is_empty());
            let tools = config.available_tools.expect("tools present");
            assert_eq!(tools.available, handoff_default_tools());
            assert_eq!(tools.enable_general_tool, Some(false));
        }
        let sender = agent_definition_of(&template, HANDOFF_SENDER_NODE_ID);
        let receiver = agent_definition_of(&template, HANDOFF_RECEIVER_NODE_ID);
        let sender_prompt = sender
            .config
            .expect("sender config")
            .system_prompt
            .expect("prompt");
        let receiver_prompt = receiver
            .config
            .expect("receiver config")
            .system_prompt
            .expect("prompt");
        assert_ne!(sender_prompt, receiver_prompt);
    }

    #[test]
    fn handoff_participants_are_used_verbatim() {
        let mut sender = handoff_sender_inline_definition();
        sender.id = "caller-sender".into();
        sender.name = "Caller Sender".into();
        let mut receiver = handoff_receiver_inline_definition();
        receiver.id = "caller-receiver".into();
        receiver.name = "Caller Receiver".into();
        let template = create_handoff_workflow_with_participants(&sender, &receiver);
        assert_eq!(
            agent_definition_of(&template, HANDOFF_SENDER_NODE_ID).id,
            "caller-sender"
        );
        assert_eq!(
            agent_definition_of(&template, HANDOFF_RECEIVER_NODE_ID).id,
            "caller-receiver"
        );
    }

    #[test]
    fn handoff_toolsets_stay_independent_per_participant() {
        let template = create_handoff_workflow_with_prompts_and_toolsets(
            None,
            None,
            &["attempt_completion".to_string()],
            &["attempt_completion".to_string(), "read_file".to_string()],
        );
        let sender_tools = agent_definition_of(&template, HANDOFF_SENDER_NODE_ID)
            .config
            .expect("sender config")
            .available_tools
            .expect("tools")
            .available;
        let receiver_tools = agent_definition_of(&template, HANDOFF_RECEIVER_NODE_ID)
            .config
            .expect("receiver config")
            .available_tools
            .expect("tools")
            .available;
        assert_ne!(sender_tools, receiver_tools);
        assert!(receiver_tools.contains(&"read_file".to_string()));
    }

    #[test]
    fn handoff_prompt_override_replaces_embedded_default() {
        let template = create_handoff_workflow_with_prompts(
            Some("sender override".into()),
            Some("receiver override".into()),
        );
        let sender = agent_definition_of(&template, HANDOFF_SENDER_NODE_ID);
        let receiver = agent_definition_of(&template, HANDOFF_RECEIVER_NODE_ID);
        assert_eq!(
            sender
                .config
                .expect("sender config")
                .system_prompt
                .as_deref(),
            Some("sender override")
        );
        assert_eq!(
            receiver
                .config
                .expect("receiver config")
                .system_prompt
                .as_deref(),
            Some("receiver override")
        );
    }
}
