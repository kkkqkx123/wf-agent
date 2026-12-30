use serde::{Deserialize, Serialize};

use crate::tool::{Tool, ToolType};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolParameterDescription {
    pub name: String,
    pub r#type: String,
    pub required: bool,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_value: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolDescriptionData {
    pub id: String,
    pub r#type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub description: String,
    pub parameters: Vec<ToolParameterDescription>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tips: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub examples: Option<Vec<String>>,
}

impl ToolDescriptionData {
    /// Derives the LLM-facing description from the tool definition.
    ///
    /// The tool definition is the single source of truth; this view is
    /// rebuilt from it so a description can never drift from its tool. Tips
    /// and examples are not part of the tool definition and stay empty here.
    pub fn from_tool(tool: &Tool) -> Self {
        let r#type = match &tool.tool_type {
            ToolType::Stateless => "STATELESS",
            ToolType::Stateful => "STATEFUL",
            ToolType::Rest => "REST",
            ToolType::BuiltIn => "BUILTIN",
            ToolType::Mcp => "MCP",
        }
        .to_string();
        let category = tool.metadata.as_ref().and_then(|m| m.category.clone());
        let parameters = tool
            .parameters
            .as_ref()
            .map(|schema| {
                schema
                    .properties
                    .iter()
                    .map(|(name, prop)| ToolParameterDescription {
                        name: name.clone(),
                        r#type: prop.property_type.clone(),
                        required: schema.required.iter().any(|r| r == name),
                        description: prop.description.clone().unwrap_or_default(),
                        default_value: prop.default.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            id: tool.id.clone(),
            r#type,
            category,
            description: tool.description.clone(),
            parameters,
            tips: None,
            examples: None,
        }
    }
}
