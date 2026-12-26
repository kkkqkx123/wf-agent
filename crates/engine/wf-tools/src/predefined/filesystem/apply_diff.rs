//! Definition of the apply_diff tool.

use wf_types::tool::{ToolRiskLevel, ToolType};

use crate::predefined::schema::{ToolDefinition, ToolParameter};

pub static APPLY_DIFF: ToolDefinition = ToolDefinition {
    id: "apply_diff",
    tool_type: ToolType::Stateless,
    risk_level: ToolRiskLevel::Write,
    create_checkpoint: Some(wf_types::tool::ToolCheckpointTiming::Before),
    category: "filesystem",
    tags: &["diff", "search-replace"],
    description: "Apply SEARCH/REPLACE blocks to modify a file. Each block contains a SEARCH section and a REPLACE section delimited by '<<<<<<< SEARCH' and '>>>>>>> REPLACE'.",
    parameters: &[
        ToolParameter { name: "path", r#type: "string", required: true, description: "Path to the file to modify (relative paths resolve against the execution working directory)", default_json: None, constraints: None },
        ToolParameter { name: "diff", r#type: "string", required: true, description: "The SEARCH/REPLACE diff content", default_json: None, constraints: None },
        ToolParameter { name: "force", r#type: "boolean", required: false, description: "Acknowledge and overwrite even when another session or external editor modified the file after your last read (required in require_ack mode)", default_json: Some("false"), constraints: None },
    ],
    tips: None,
    examples: None,
};
