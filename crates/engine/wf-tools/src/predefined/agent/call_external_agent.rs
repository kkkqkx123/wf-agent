//! Definition of the call_external_agent tool (builtin type). Execution is
//! handled by the builtin handler through the shared ACP connection
//! manager. The definition is capability-gated: it joins the default
//! catalog only when the runtime wired an ACP manager.

use wf_types::tool::{ToolRiskLevel, ToolType};

use crate::predefined::schema::{ToolDefinition, ToolParameter};

pub static CALL_EXTERNAL_AGENT: ToolDefinition = ToolDefinition {
    id: "call_external_agent",
    tool_type: ToolType::BuiltIn,
    risk_level: ToolRiskLevel::System,
    create_checkpoint: None,
    category: "agent",
    tags: &["call", "acp", "external"],
    description: "Delegate one prompt turn to a configured external ACP agent (for example a locally installed coding agent speaking the Agent Client Protocol). The external agent runs its own model, tools and loop; this host observes its streamed text, tool calls and usage, answers its permission/file/terminal requests under local policy, and returns the folded result plus the ACP session id for continuation. Cancelling the caller cancels the external turn.",
    parameters: &[
        ToolParameter {
            name: "agent",
            r#type: "string",
            required: true,
            description: "The configured ACP agent id to invoke",
            default_json: None,
            constraints: None,
        },
        ToolParameter {
            name: "prompt",
            r#type: "string",
            required: true,
            description: "The task prompt for the external agent",
            default_json: None,
            constraints: None,
        },
        ToolParameter {
            name: "session_id",
            r#type: "string",
            required: false,
            description: "Existing ACP session id to continue; absent creates a new session",
            default_json: None,
            constraints: None,
        },
        ToolParameter {
            name: "load_session",
            r#type: "boolean",
            required: false,
            description: "Restore the session with history replay (session/load) instead of continuing it in place",
            default_json: Some("false"),
            constraints: None,
        },
        ToolParameter {
            name: "mode",
            r#type: "string",
            required: false,
            description: "Agent session mode to select for this session",
            default_json: None,
            constraints: None,
        },
        ToolParameter {
            name: "config_options",
            r#type: "object",
            required: false,
            description: "Session config option selections keyed by option id (boolean or value id)",
            default_json: None,
            constraints: None,
        },
        ToolParameter {
            name: "timeout_ms",
            r#type: "integer",
            required: false,
            description: "Maximum turn wall-clock time in milliseconds",
            default_json: None,
            constraints: None,
        },
        ToolParameter {
            name: "wait",
            r#type: "boolean",
            required: false,
            description: "Whether to wait for the external turn to complete; false dispatches detached and returns a background_id to poll with external_agent_result",
            default_json: Some("true"),
            constraints: None,
        },
        ToolParameter {
            name: "mcp_servers",
            r#type: "array",
            required: false,
            description: "Names of configured MCP servers to declare to the external agent for this session",
            default_json: None,
            constraints: None,
        },
    ],
    tips: None,
    examples: Some(&[
        "call_external_agent(\"claude-code\", \"Review the changes on this branch\")",
        "call_external_agent(\"gemini-cli\", \"Explain the retry logic in src/client.rs\", session_id: \"ses_123\")",
    ]),
};
