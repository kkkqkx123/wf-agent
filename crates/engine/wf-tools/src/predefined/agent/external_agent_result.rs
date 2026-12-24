//! Definition of the external_agent_result tool (builtin type): reads
//! back one detached external-agent turn dispatched with `wait=false`.
//! Execution is handled by the builtin handler through the shared ACP
//! connection manager's background-turn registry.

use wf_types::tool::{ToolRiskLevel, ToolType};

use crate::predefined::schema::{ToolDefinition, ToolParameter};

pub static EXTERNAL_AGENT_RESULT: ToolDefinition = ToolDefinition {
    id: "external_agent_result",
    tool_type: ToolType::BuiltIn,
    risk_level: ToolRiskLevel::ReadOnly,
    create_checkpoint: None,
    category: "agent",
    tags: &["call", "acp", "external", "background"],
    description: "Read the status and, when finished, the result of a detached external-agent turn that call_external_agent dispatched with wait=false. Returns running/completed/failed plus the folded outcome (text, tools, usage, session id) or the failure message.",
    parameters: &[ToolParameter {
        name: "background_id",
        r#type: "string",
        required: true,
        description: "Background turn id returned by call_external_agent with wait=false",
        default_json: None,
        constraints: None,
    }],
    tips: None,
    examples: Some(&["external_agent_result(\"bg_123\")"]),
};
