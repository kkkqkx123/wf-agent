use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Variable names read through the shared variable view for volatile tail assembly.
pub const TODO_LIST_VARIABLE: &str = "todo_list";
pub const PINNED_FILES_VARIABLE: &str = "pinned_files";
pub const WORKSPACE_FILE_TREE_VARIABLE: &str = "workspace_file_tree";
pub const CUSTOM_DATA_VARIABLE: &str = "custom_data";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DynamicContextConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_current_time: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_todo_list: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_workspace_files: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_pinned_files: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_skills: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_workflows: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_environment_info: Option<bool>,
    /// Include project instruction files (`AGENTS.md` chain from the
    /// global config directory and the execution workdir ancestors) as
    /// one `project_instructions` section of the stable header. Opt-in:
    /// `None`/false keeps the historical header composition.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_project_instructions: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_sections: Option<std::collections::HashMap<String, String>>,
}

/// Inputs captured at a task boundary so the volatile dynamic-context
/// tail can be rendered per request instead of stored in history.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DynamicContextInputs {
    pub config: DynamicContextConfig,
    /// Only the variable values the volatile tail may read are kept.
    #[serde(default)]
    pub variables: std::collections::HashMap<String, Value>,
}
