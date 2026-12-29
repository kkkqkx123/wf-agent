use serde::{Deserialize, Serialize};

use crate::Id;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NodeTemplate {
    pub id: Id,
    pub name: String,
    pub description: String,
    pub node_type: String,
    pub default_config: Option<serde_json::Value>,
    /// Business version label of the template, when it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}
