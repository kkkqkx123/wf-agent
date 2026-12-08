//! Manual-gate variant of [`execute_command`].
//!
//! The tool reuses the exact same handler as the stateless command executor,
//! so command policy, workspace scope, sandbox and checkpoint sampling stay
//! single-sourced. It differs only in metadata: the manual-gate marker makes
//! the approval coordinator escalate every call to a human before execution.
//! A host registers this tool only when the shell manual-gate switch is on;
//! with the switch off the definition stays out of the default catalogue and
//! the model cannot see or call it.

use wf_types::tool::{ToolRiskLevel, ToolType};

use crate::error::ToolResult;
use crate::predefined::schema::{ToolDefinition, ToolParameter};
use crate::registry::ToolRegistry;
use crate::shell::execute_command_handler;
use wf_shell::config::ShellToolConfig;

pub static EXECUTE_COMMAND_MANUAL: ToolDefinition = ToolDefinition {
    id: "execute_command_manual",
    tool_type: ToolType::Stateless,
    risk_level: ToolRiskLevel::Execute,
    create_checkpoint: None,
    category: "shell",
    tags: &["shell", "command", "manual-gate"],
    description: "Execute a shell command only after a human approves it. Use this when the command needs live human observation; otherwise use execute_command. Approval decides whether the system runs the command; the human does not provide the output.",
    parameters: &[
        ToolParameter { name: "command", r#type: "string", required: true, description: "The shell command to execute", default_json: None, constraints: None },
        ToolParameter { name: "timeout", r#type: "number", required: false, description: "Timeout in seconds (default 300)", default_json: Some("300"), constraints: None },
        ToolParameter { name: "cwd", r#type: "string", required: false, description: "Working directory for the command", default_json: None, constraints: None },
        ToolParameter { name: "input", r#type: "string", required: false, description: "Input written once to stdin after start (a trailing newline is appended, then stdin is closed)", default_json: None, constraints: None },
    ],
    tips: Some(&["Prefer relative paths anchored at the working directory", "Avoid interactive commands"]),
    examples: Some(&[
        "execute_command_manual(\"cargo build\")",
    ]),
};

/// Build the registry-facing definition carrying the manual-gate marker.
pub fn manual_gate_tool_def() -> wf_types::tool::Tool {
    let mut tool = EXECUTE_COMMAND_MANUAL.tool_def();
    tool.metadata
        .as_mut()
        .expect("invariant: tool_def always sets metadata")
        .custom_fields
        .get_or_insert_default()
        .insert(
            crate::approval::MANUAL_GATE_METADATA_KEY.to_string(),
            serde_json::Value::Bool(true),
        );
    tool
}

/// Register the manual-gate tool definition and its handler.
///
/// The handler is the same `execute_command` handler; only the definition
/// carries the manual-gate marker consumed by the approval coordinator.
pub fn register(registry: &ToolRegistry, config: &ShellToolConfig) -> ToolResult<()> {
    registry.register_stateless_async_handler(
        "execute_command_manual",
        execute_command_handler(config.clone()),
    );
    registry.register_tool(manual_gate_tool_def());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_core::Registry;

    #[test]
    fn manual_gate_tool_carries_marker() {
        let tool = manual_gate_tool_def();
        assert_eq!(tool.id, "execute_command_manual");
        assert!(crate::approval::requires_manual_gate(Some(&tool)));
    }

    #[test]
    fn switch_controls_registration() {
        // The parent shell registration is what consults the switch; the
        // leaf register is unconditional by design.
        let registry = ToolRegistry::new();
        crate::predefined::shell::register(&registry, &ShellToolConfig::default()).unwrap();
        assert!(!registry.has("execute_command_manual"));

        let enabled = ShellToolConfig {
            manual_gate_enabled: true,
            ..Default::default()
        };
        let enabled_registry = ToolRegistry::new();
        crate::predefined::shell::register(&enabled_registry, &enabled).unwrap();
        assert!(enabled_registry.has("execute_command_manual"));
    }
}
