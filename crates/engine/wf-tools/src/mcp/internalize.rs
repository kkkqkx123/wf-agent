//! Unified MCP-to-native internalization.
//!
//! Generic discovery (`registration`) exposes every server tool as
//! `mcp_{server}__{tool}` with `ToolRiskLevel::Mcp`. First-party
//! integrations that happen to speak MCP (remote daemon, managed service)
//! instead internalize: same transport, but registered as native tools with
//! preserved risk, stable ids and domain policy. This module owns only the
//! transport-free shape conversion so each integration reuses one policy.

use wf_types::tool::{Tool, ToolMetadata, ToolRiskLevel, ToolType};

use super::registration::{convert_input_schema, sanitize_id_component};
use super::rmcp_client::{McpToolAnnotations, McpToolInfo};

/// Policy for internalizing one MCP server into native tools.
#[derive(Debug, Clone)]
pub struct McpInternalizePolicy {
    /// Logical server name (used for tags and diagnostics).
    pub server_name: String,
    /// Prefix for generated tool ids (for example `remote_`).
    pub id_prefix: String,
    /// Tool allowlist intersected with discovery. `None` keeps all.
    pub allowed_tools: Option<Vec<String>>,
}

impl McpInternalizePolicy {
    pub fn new(server_name: impl Into<String>, id_prefix: impl Into<String>) -> Self {
        Self {
            server_name: server_name.into(),
            id_prefix: id_prefix.into(),
            allowed_tools: None,
        }
    }

    pub fn with_allowed_tools(mut self, allowed: Vec<String>) -> Self {
        self.allowed_tools = Some(allowed);
        self
    }

    /// Whether a discovered tool survives the allowlist.
    pub fn is_allowed(&self, tool: &str) -> bool {
        match self.allowed_tools.as_deref() {
            None => true,
            Some(allowed) => allowed.iter().any(|name| name == tool),
        }
    }

    /// Native tool id for one backend tool.
    pub fn tool_id(&self, tool: &str) -> String {
        format!("{}{}", self.id_prefix, sanitize_id_component(tool))
    }
}

/// Map MCP annotations to the native risk level.
/// Read-only stays read-only; everything else fails closed to execute so
/// unknown or untrusted servers never gain a permissive default.
pub fn risk_for_annotations(annotations: Option<&McpToolAnnotations>) -> ToolRiskLevel {
    if annotations.and_then(|a| a.read_only) == Some(true) {
        ToolRiskLevel::ReadOnly
    } else {
        ToolRiskLevel::Execute
    }
}

/// Build a native tool for one discovered MCP tool. The caller supplies the
/// final tool id so `remote_*` and other stable namespaces stay in the
/// owning integration, not in this generic helper.
pub fn native_tool_for_mcp(
    server_name: &str,
    info: &McpToolInfo,
    tool_id: &str,
    category: &str,
) -> Tool {
    Tool {
        id: tool_id.to_string(),
        name: tool_id.to_string(),
        description: info
            .description
            .clone()
            .unwrap_or_else(|| format!("MCP tool '{}' on server '{}'", info.name, server_name)),
        tool_type: ToolType::Stateless,
        parameters: info.input_schema.as_ref().map(convert_input_schema),
        metadata: Some(ToolMetadata {
            category: Some(category.to_string()),
            tags: Some(vec![
                "mcp".to_string(),
                format!("mcp_server:{server_name}"),
                info.name.clone(),
            ]),
            documentation_url: None,
            custom_fields: None,
            risk_level: Some(risk_for_annotations(info.annotations.as_ref())),
            auto_approvable: None,
            create_checkpoint: None,
            exposure: None,
        }),
        config: Some(serde_json::json!({ "server_name": server_name, "mcp_tool_name": info.name })),
        enabled: Some(true),
        strict: None,
        default_timeout_ms: None,
    }
}

/// Filter discovery output through the internalization policy.
pub fn filter_allowed<'a>(
    policy: &McpInternalizePolicy,
    tools: &'a [McpToolInfo],
) -> Vec<&'a McpToolInfo> {
    tools
        .iter()
        .filter(|info| policy.is_allowed(&info.name))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(name: &str, read_only: Option<bool>) -> McpToolInfo {
        McpToolInfo {
            name: name.to_string(),
            description: Some("d".to_string()),
            input_schema: Some(serde_json::json!({"type": "object"})),
            annotations: Some(McpToolAnnotations {
                read_only,
                destructive: None,
                idempotent: None,
                open_world: None,
            }),
        }
    }

    #[test]
    fn risk_fails_closed_without_read_only() {
        assert_eq!(
            risk_for_annotations(Some(&McpToolAnnotations {
                read_only: Some(true),
                destructive: None,
                idempotent: None,
                open_world: None,
            })),
            ToolRiskLevel::ReadOnly
        );
        assert_eq!(risk_for_annotations(None), ToolRiskLevel::Execute);
        assert_eq!(
            risk_for_annotations(Some(&McpToolAnnotations {
                read_only: None,
                destructive: Some(false),
                idempotent: None,
                open_world: None,
            })),
            ToolRiskLevel::Execute
        );
    }

    #[test]
    fn policy_filters_and_names() {
        let policy = McpInternalizePolicy::new("ssh", "remote_")
            .with_allowed_tools(vec!["exec".to_string()]);
        assert!(policy.is_allowed("exec"));
        assert!(!policy.is_allowed("other"));
        assert_eq!(policy.tool_id("exec"), "remote_exec");
        let all = vec![info("exec", Some(true)), info("other", None)];
        assert_eq!(filter_allowed(&policy, &all).len(), 1);
    }

    #[test]
    fn native_tool_preserves_risk_and_schema() {
        let item = info("exec", Some(true));
        let tool = native_tool_for_mcp("ssh", &item, "remote_exec", "remote");
        assert_eq!(tool.id, "remote_exec");
        assert_eq!(tool.tool_type, ToolType::Stateless);
        assert_eq!(
            tool.metadata.as_ref().and_then(|m| m.risk_level.clone()),
            Some(ToolRiskLevel::ReadOnly)
        );
        assert!(tool.parameters.is_some());
    }
}
