//! Definition of the write_file tool.

use wf_types::tool::{ToolRiskLevel, ToolType};

use crate::predefined::schema::{ToolDefinition, ToolParameter};

pub static WRITE_FILE: ToolDefinition = ToolDefinition {
    id: "write_file",
    tool_type: ToolType::Stateless,
    risk_level: ToolRiskLevel::Write,
    create_checkpoint: Some(wf_types::tool::ToolCheckpointTiming::Before),
    category: "filesystem",
    tags: &["write", "file"],
    description: "Write content to a file at the given path. Creates the file and any missing parent directories; overwrites existing content.",
    parameters: &[
        ToolParameter { name: "path", r#type: "string", required: true, description: "Path to the file (relative paths resolve against the execution working directory)", default_json: None, constraints: None },
        ToolParameter { name: "content", r#type: "string", required: true, description: "Content to write to the file", default_json: None, constraints: None },
        ToolParameter { name: "force", r#type: "boolean", required: false, description: "Acknowledge and overwrite even when another session or external editor modified the file after your last read (required in require_ack mode)", default_json: Some("false"), constraints: None },
    ],
    tips: Some(&["Always read the file first before overwriting"]),
    examples: None,
};
