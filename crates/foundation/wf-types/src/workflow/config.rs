use serde::{Deserialize, Serialize};

use crate::checkpoint::workflow::WorkflowCheckpointConfig;
use crate::config::workspace_directories::DirectoryBinding;
use crate::execution::RetryPolicy;
use crate::message::Message;
use crate::tool::AvailableTools;
use crate::workflow::error_branch::WorkflowErrorDefault;
use crate::Metadata;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowConfig {
    /// Wall-clock timeout in milliseconds. `Some(0)` disables the entry
    /// wall-clock bound; absent keeps the host default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    /// Default per-node timeout in milliseconds. `Some(0)` disables the
    /// per-node wall-clock bound; absent keeps runtime defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_timeout_ms: Option<u64>,
    /// Persistent directory policies this workflow binds at execution time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directories: Option<Vec<DirectoryBinding>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_steps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<WorkflowCheckpointConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_policy: Option<RetryPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_approval: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available_tools: Option<AvailableTools>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_messages: Option<Vec<Message>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_prompt_template_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_prompt_template_variables: Option<Metadata>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub static_contexts: Option<Vec<serde_json::Value>>,
    /// Workflow-level catch-all error route: used when a terminal node
    /// failure matches no node-level error edge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_default: Option<WorkflowErrorDefault>,
}
