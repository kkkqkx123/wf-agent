//! Definition of the apply_patch tool.

use wf_types::tool::{ToolRiskLevel, ToolType};

use crate::predefined::schema::{ToolDefinition, ToolParameter};

pub static APPLY_PATCH: ToolDefinition = ToolDefinition {
    id: "apply_patch",
    tool_type: ToolType::Stateless,
    risk_level: ToolRiskLevel::Write,
    create_checkpoint: Some(wf_types::tool::ToolCheckpointTiming::Both),
    category: "filesystem",
    tags: &["patch", "diff"],
    description: "Apply a Codex-style patch to the filesystem. The patch is a sequence of Add File, Delete File and Update File operations delimited by '*** Begin Patch' and '*** End Patch'.",
    parameters: &[
        ToolParameter { name: "patch", r#type: "string", required: true, description: "The patch content in Codex apply_patch format", default_json: None, constraints: None },
        ToolParameter { name: "force", r#type: "boolean", required: false, description: "Acknowledge and overwrite even when another session or external editor modified the file after your last read (required in require_ack mode)", default_json: Some("false"), constraints: None },
    ],
    tips: Some(&["Use Update File with @@ context markers for reliable matches"]),
    examples: Some(&["apply_patch(\"*** Begin Patch\\n*** Add File: new.txt\\n+hello\\n*** End Patch\")"]),
};
