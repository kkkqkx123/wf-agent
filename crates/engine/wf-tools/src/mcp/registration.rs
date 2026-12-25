//! Dynamic registration of MCP server tools into a [`ToolRegistry`].
//!
//! Two kinds of tools are registered:
//!
//! - the generic [`USE_MCP`] tool (`use_mcp(server_name, tool_name,
//!   arguments)`), which can call any tool / resource on any configured
//!   server;
//! - one `Tool` per discovered MCP tool (`mcp_{server}_{tool}`), so each
//!   server tool is directly callable and visible to the LLM with its own
//!   description and input schema.

use std::collections::BTreeMap;

use serde_json::Value;

use wf_common::lock::lock_ok;
use wf_types::tool::{
    Tool, ToolMetadata, ToolParameterSchema, ToolPropertySchema, ToolRiskLevel, ToolType,
};

use crate::error::ToolResult;
use crate::mcp::connection::McpConnectionManager;
use crate::mcp::rmcp_client::McpToolInfo;
use crate::predefined::integration::USE_MCP;
use crate::registry::ToolRegistry;

/// Id prefix for dynamically registered per-tool entries.
pub const MCP_TOOL_ID_PREFIX: &str = "mcp_";

/// Register the generic `use_mcp` tool into the registry.
pub fn register_use_mcp(registry: &ToolRegistry) -> ToolResult<()> {
    let tool = USE_MCP.tool_def();
    registry.register_tool(tool);
    Ok(())
}

/// Convert an MCP `inputSchema` into the framework's prompt-facing schema.
/// This is a hint, not an execution contract: MCP servers validate their own
/// arguments, so shapes this model cannot represent are kept permissive
/// instead of being narrowed into a type the server may reject.
pub fn convert_input_schema(input_schema: &Value) -> ToolParameterSchema {
    let required: Vec<String> = input_schema
        .get("required")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    let mut properties: BTreeMap<String, ToolPropertySchema> = BTreeMap::new();
    if let Some(props) = input_schema.get("properties").and_then(|v| v.as_object()) {
        for (name, prop) in props {
            properties.insert(
                name.clone(),
                convert_json_property(prop, required.contains(name)),
            );
        }
    }

    ToolParameterSchema {
        r#type: "object".into(),
        properties,
        required,
        additional_properties: input_schema
            .get("additionalProperties")
            .and_then(|v| v.as_bool()),
    }
}

/// Valid JSON Schema type values for tool property declarations.
const VALID_PROPERTY_TYPES: &[&str] = &[
    "string", "number", "integer", "boolean", "array", "object", "null",
];

/// Convert one JSON-Schema property (MCP subset) into a strongly-typed
/// schema. Recognized keywords: type, description, enum, default, items,
/// pattern, min/max bounds and min/max items/properties.
fn convert_json_property(json: &Value, _required: bool) -> ToolPropertySchema {
    let property_type = schema_type_hint(json);

    let items = json
        .get("items")
        .filter(|v| v.is_object())
        .map(|v| Box::new(convert_json_property(v, false)));

    let nested_properties = json
        .get("properties")
        .and_then(|v| v.as_object())
        .map(|props| {
            props
                .iter()
                .map(|(n, p)| (n.clone(), convert_json_property(p, false)))
                .collect()
        });

    ToolPropertySchema {
        r#ref: json.get("$ref").and_then(Value::as_str).map(String::from),
        property_type,
        description: json
            .get("description")
            .and_then(|d| d.as_str())
            .map(String::from),
        r#enum: json.get("enum").and_then(|e| e.as_array()).cloned(),
        items,
        properties: nested_properties,
        required: json.get("required").and_then(|r| r.as_array()).map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        }),
        additional_properties: json.get("additionalProperties").and_then(|v| v.as_bool()),
        default: json.get("default").cloned(),
        pattern: json
            .get("pattern")
            .and_then(|v| v.as_str())
            .map(String::from),
        min_length: json.get("minLength").and_then(|v| v.as_u64()),
        max_length: json.get("maxLength").and_then(|v| v.as_u64()),
        minimum: json.get("minimum").and_then(|v| v.as_f64()),
        maximum: json.get("maximum").and_then(|v| v.as_f64()),
        exclusive_minimum: json.get("exclusiveMinimum").and_then(|v| v.as_f64()),
        exclusive_maximum: json.get("exclusiveMaximum").and_then(|v| v.as_f64()),
        min_items: json.get("minItems").and_then(|v| v.as_u64()),
        max_items: json.get("maxItems").and_then(|v| v.as_u64()),
        min_properties: json.get("minProperties").and_then(|v| v.as_u64()),
        format: json
            .get("format")
            .and_then(|v| v.as_str())
            .map(String::from),
    }
}

fn schema_type_hint(json: &Value) -> String {
    match json.get("type") {
        Some(Value::String(name)) if VALID_PROPERTY_TYPES.contains(&name.as_str()) => name.clone(),
        Some(Value::Array(types)) => union_type_hint(types),
        Some(_) => shape_type_hint(json),
        None => shape_type_hint(json),
    }
}

/// Type hint for a JSON Schema `type` union. The wire property carries a
/// single `type`, so a union of several concrete types cannot be expressed
/// without lying to the provider. Only a single valid type (e.g. `["string"]`
/// or `["null"]`) is representable; anything else stays unconstrained.
fn union_type_hint(types: &[Value]) -> String {
    let valid: Vec<&str> = types
        .iter()
        .filter_map(Value::as_str)
        .filter(|name| VALID_PROPERTY_TYPES.contains(name))
        .collect();
    if valid.len() == 1 {
        valid[0].to_string()
    } else {
        String::new()
    }
}

/// Infer a type from the shape of a schema that has no usable `type` keyword.
/// Recognizable object/array shapes still get their type; composite keywords
/// such as `oneOf`/`anyOf`/`allOf` and unrecognized shapes stay unconstrained
/// instead of being forged into `string`.
fn shape_type_hint(json: &Value) -> String {
    let object_like = json.get("properties").is_some_and(Value::is_object)
        || json
            .get("additionalProperties")
            .is_some_and(Value::is_object);
    if object_like {
        "object".to_string()
    } else if json.get("items").is_some() {
        "array".to_string()
    } else {
        String::new()
    }
}

/// Build the registry-facing tool for one discovered MCP tool. The registry
/// identity and the model-visible name share the sanitized global id so the
/// declaration the model calls resolves back to the registry entry. The
/// original server-side tool name is kept in the tool config for execution
/// and approval lookups.
pub fn mcp_tool_to_tool(server_name: &str, info: &McpToolInfo) -> Tool {
    let metadata = ToolMetadata {
        category: Some("integration".into()),
        tags: Some(vec![
            "mcp".to_string(),
            format!("mcp_server:{}", server_name),
        ]),
        documentation_url: None,
        custom_fields: None,
        risk_level: Some(ToolRiskLevel::Mcp),
        auto_approvable: None,
        create_checkpoint: None,
        exposure: None,
    };

    let tool_id = sanitized_mcp_tool_id(MCP_TOOL_ID_PREFIX, server_name, &info.name);
    // Keep the server's original inputSchema verbatim in config. The prompt
    // schema is a lossy view; execution and debugging need the real definition
    // (oneOf/anyOf/allOf/$ref included) after the lossy conversion flattened it.
    let mut config = serde_json::json!({
        "server_name": server_name,
        "mcp_tool_name": info.name,
    });
    if let Some(schema) = info.input_schema.as_ref() {
        config["input_schema"] = schema.clone();
    }
    Tool {
        id: tool_id.clone(),
        name: tool_id,
        description: info
            .description
            .clone()
            .unwrap_or_else(|| format!("MCP tool '{}' on server '{}'", info.name, server_name)),
        tool_type: ToolType::Mcp,
        parameters: info.input_schema.as_ref().map(convert_input_schema),
        metadata: Some(metadata),
        config: Some(config),
        enabled: Some(true),
        strict: None,
        default_timeout_ms: None,
    }
}

/// Register the `use_mcp` tool plus every tool discovered on registered
/// servers. Lazy servers that are not yet connected are skipped; their tools
/// are registered after the first connection (see
/// [`register_connected_tools`]).
pub fn register_mcp_tools(
    registry: &ToolRegistry,
    manager: &McpConnectionManager,
) -> ToolResult<()> {
    register_use_mcp(registry)?;
    register_connected_tools(registry, manager);
    Ok(())
}

/// Options controlling dynamic MCP tool registration.
#[derive(Debug, Clone)]
pub struct McpToolRegistrationOptions {
    /// Register only hot tools (by call count). Requires an analytics source
    /// to be wired via [`McpToolsRegistrar`]; falls back to no-op otherwise.
    pub only_hot_tools: bool,
    /// Maximum number of tools to register. Defaults to unlimited; a limit
    /// must be an explicit caller decision.
    pub max_tools: usize,
    /// Id prefix for registered tools (default: `mcp_`).
    pub tool_name_prefix: String,
    /// Track registrations so they can be unregistered later.
    pub track_registrations: bool,
}

impl Default for McpToolRegistrationOptions {
    fn default() -> Self {
        Self {
            only_hot_tools: false,
            max_tools: usize::MAX,
            tool_name_prefix: "mcp_".into(),
            track_registrations: true,
        }
    }
}

/// Sanitize a server/tool name into a safe id component (lowercase,
/// non-alphanumeric to `_`).
pub fn sanitize_id_component(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "_".into()
    } else {
        out
    }
}

/// Build the sanitized tool id: `{prefix}{server}__{tool}`.
pub fn sanitized_mcp_tool_id(prefix: &str, server_name: &str, tool_name: &str) -> String {
    format!(
        "{}{}__{}",
        prefix,
        sanitize_id_component(server_name),
        sanitize_id_component(tool_name)
    )
}

/// Resolve a registration id without letting a sanitized-name collision
/// overwrite an unrelated tool. The same server/tool pair keeps its stable
/// id; a collision gets a deterministic suffix.
fn mcp_tool_id_for(
    registry: &ToolRegistry,
    prefix: &str,
    server_name: &str,
    tool_name: &str,
) -> Option<String> {
    let base = sanitized_mcp_tool_id(prefix, server_name, tool_name);
    let Some(existing) = registry.get_tool(&base) else {
        return Some(base);
    };
    let same_tool = existing.config.as_ref().is_some_and(|config| {
        config.get("server_name").and_then(Value::as_str) == Some(server_name)
            && config.get("mcp_tool_name").and_then(Value::as_str) == Some(tool_name)
    });
    if same_tool {
        return Some(base);
    }

    let digest = blake3::hash(format!("{server_name}\0{tool_name}").as_bytes())
        .to_hex()
        .to_string();
    let candidate = format!("{base}__{}", &digest[..8]);
    registry.get_tool(&candidate).is_none().then_some(candidate)
}

/// Tracks dynamic MCP tool registrations and supports unregistering them.
pub struct McpToolsRegistrar {
    registered_tool_ids: std::sync::Mutex<std::collections::HashSet<String>>,
    registration_map: std::sync::Mutex<std::collections::HashMap<String, (String, String)>>,
    options: McpToolRegistrationOptions,
}

impl McpToolsRegistrar {
    pub fn new(options: McpToolRegistrationOptions) -> Self {
        Self {
            registered_tool_ids: std::sync::Mutex::new(std::collections::HashSet::new()),
            registration_map: std::sync::Mutex::new(std::collections::HashMap::new()),
            options,
        }
    }

    pub fn options(&self) -> &McpToolRegistrationOptions {
        &self.options
    }

    /// Register tools from all connected servers with the configured
    /// filtering (max_tools / only_hot_tools / prefix). Returns the ids of
    /// newly registered tools.
    pub fn register_mcp_tools(
        &self,
        registry: &ToolRegistry,
        manager: &McpConnectionManager,
        analytics: Option<&crate::mcp::analytics::McpUsageAnalytics>,
    ) -> Vec<String> {
        if self.options.only_hot_tools && analytics.is_none() {
            return Vec::new();
        }

        let mut registered = Vec::new();
        let mut remaining = self.options.max_tools;

        let hot_tools: Option<Vec<crate::mcp::analytics::ToolStats>> =
            if self.options.only_hot_tools {
                analytics.map(|a| a.get_hot_tools(remaining))
            } else {
                None
            };

        let mut servers: Vec<String> = manager
            .registry()
            .list()
            .into_iter()
            .filter(|e| !e.tools.is_empty())
            .map(|e| e.name)
            .collect();
        servers.sort();

        'outer: for server in &servers {
            let Some(entry) = manager.registry().get(server) else {
                continue;
            };
            let mut tools = entry.tools.clone();
            tools.sort_by(|a, b| a.name.cmp(&b.name));
            for info in &tools {
                if self.options.only_hot_tools {
                    let Some(hot) = &hot_tools else {
                        continue 'outer;
                    };
                    if !hot
                        .iter()
                        .any(|t| t.server_name == *server && t.tool_name == info.name)
                    {
                        continue;
                    }
                }
                if remaining == 0 {
                    break 'outer;
                }

                let Some(tool_id) =
                    mcp_tool_id_for(registry, &self.options.tool_name_prefix, server, &info.name)
                else {
                    tracing::warn!(
                        server = %server,
                        tool = %info.name,
                        "MCP tool id collision could not be resolved; skipping registration"
                    );
                    continue;
                };
                if wf_common::lock::lock_ok(self.registered_tool_ids.lock()).contains(&tool_id) {
                    continue;
                }

                let tool = mcp_tool_to_tool(server, info);
                let mut tool = tool;
                tool.id = tool_id.clone();
                tool.name = tool_id.clone();
                registry.register_tool(tool);

                if self.options.track_registrations {
                    lock_ok(self.registered_tool_ids.lock()).insert(tool_id.clone());
                    lock_ok(self.registration_map.lock())
                        .insert(tool_id.clone(), (server.clone(), info.name.clone()));
                }
                registered.push(tool_id);
                remaining -= 1;
            }
        }
        registered
    }

    /// Unregister a set of previously registered tool ids (default: all
    /// tracked). Returns the ids actually removed.
    pub fn unregister_mcp_tools(
        &self,
        registry: &ToolRegistry,
        tool_ids: Option<&[String]>,
    ) -> Vec<String> {
        let to_remove: Vec<String> = {
            let registered = wf_common::lock::lock_ok(self.registered_tool_ids.lock());
            match tool_ids {
                Some(ids) => ids
                    .iter()
                    .filter(|id| registered.contains(*id))
                    .cloned()
                    .collect(),
                None => registered.iter().cloned().collect(),
            }
        };

        let mut removed = Vec::new();
        for id in to_remove {
            if registry.remove_tool(&id).is_some() {
                wf_common::lock::lock_ok(self.registered_tool_ids.lock()).remove(&id);
                wf_common::lock::lock_ok(self.registration_map.lock()).remove(&id);
                removed.push(id);
            }
        }
        removed
    }

    /// Refresh one server: drop tracked ids whose tool vanished, then
    /// register the current tool set. Shared by initial connect and
    /// capability-changed callbacks so both paths converge.
    pub fn refresh_server_tools(
        &self,
        registry: &ToolRegistry,
        manager: &McpConnectionManager,
        server_name: &str,
        analytics: Option<&crate::mcp::analytics::McpUsageAnalytics>,
    ) -> Vec<String> {
        if self.options.only_hot_tools && analytics.is_none() {
            return Vec::new();
        }
        let current: Vec<String> = manager
            .registry()
            .get(server_name)
            .map(|e| e.tools.iter().map(|t| t.name.clone()).collect())
            .unwrap_or_default();
        let stale: Vec<String> = wf_common::lock::lock_ok(self.registration_map.lock())
            .iter()
            .filter(|(_, (server, tool))| *server == server_name && !current.contains(tool))
            .map(|(id, _)| id.clone())
            .collect();
        if !stale.is_empty() {
            self.unregister_mcp_tools(registry, Some(&stale));
        }
        let registered_count = wf_common::lock::lock_ok(self.registered_tool_ids.lock()).len();
        let mut remaining = self.options.max_tools.saturating_sub(registered_count);
        let hot_tools: Option<Vec<crate::mcp::analytics::ToolStats>> =
            if self.options.only_hot_tools {
                analytics.map(|a| a.get_hot_tools(remaining.max(1)))
            } else {
                None
            };
        let mut tools = manager
            .registry()
            .get(server_name)
            .map(|e| e.tools.clone())
            .unwrap_or_default();
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        let mut registered = Vec::new();
        for info in &tools {
            if self.options.only_hot_tools {
                let Some(hot) = &hot_tools else { break };
                if !hot
                    .iter()
                    .any(|t| t.server_name == server_name && t.tool_name == info.name)
                {
                    continue;
                }
            }
            if remaining == 0 {
                break;
            }
            let Some(tool_id) = mcp_tool_id_for(
                registry,
                &self.options.tool_name_prefix,
                server_name,
                &info.name,
            ) else {
                tracing::warn!(
                    server = %server_name,
                    tool = %info.name,
                    "MCP tool id collision could not be resolved; skipping registration"
                );
                continue;
            };
            if wf_common::lock::lock_ok(self.registered_tool_ids.lock()).contains(&tool_id) {
                continue;
            }
            let tool = mcp_tool_to_tool(server_name, info);
            let mut tool = tool;
            tool.id = tool_id.clone();
            tool.name = tool_id.clone();
            registry.register_tool(tool);
            if self.options.track_registrations {
                lock_ok(self.registered_tool_ids.lock()).insert(tool_id.clone());
                lock_ok(self.registration_map.lock()).insert(
                    tool_id.clone(),
                    (server_name.to_string(), info.name.clone()),
                );
            }
            registered.push(tool_id);
            remaining -= 1;
        }
        registered
    }

    pub fn is_tool_registered(&self, tool_id: &str) -> bool {
        wf_common::lock::lock_ok(self.registered_tool_ids.lock()).contains(tool_id)
    }

    pub fn registered_tool_ids(&self) -> Vec<String> {
        lock_ok(self.registered_tool_ids.lock())
            .iter()
            .cloned()
            .collect()
    }

    pub fn get_tool_info(&self, tool_id: &str) -> Option<(String, String)> {
        wf_common::lock::lock_ok(self.registration_map.lock())
            .get(tool_id)
            .cloned()
    }
}

/// Register tools from all currently connected servers.
pub fn register_connected_tools(registry: &ToolRegistry, manager: &McpConnectionManager) {
    for server in manager.connected_servers() {
        if let Some(entry) = manager.registry().get(&server) {
            for info in &entry.tools {
                let Some(tool_id) =
                    mcp_tool_id_for(registry, MCP_TOOL_ID_PREFIX, &server, &info.name)
                else {
                    tracing::warn!(
                        server = %server,
                        tool = %info.name,
                        "MCP tool id collision could not be resolved; skipping registration"
                    );
                    continue;
                };
                let mut tool = mcp_tool_to_tool(&server, info);
                tool.id = tool_id.clone();
                tool.name = tool_id;
                registry.register_tool(tool);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mcp_tool_id_format() {
        assert_eq!(
            sanitized_mcp_tool_id(MCP_TOOL_ID_PREFIX, "db", "query"),
            "mcp_db__query"
        );
    }

    #[test]
    fn test_convert_input_schema() {
        let schema = serde_json::json!({
            "type": "object",
            "required": ["sql"],
            "properties": {
                "sql": {"type": "string", "description": "SQL query"},
                "limit": {"type": "integer", "default": 10}
            },
            "additionalProperties": false
        });
        let converted = convert_input_schema(&schema);
        assert_eq!(converted.r#type, "object");
        assert_eq!(converted.required, vec!["sql"]);
        assert_eq!(converted.properties.len(), 2);
        assert_eq!(converted.properties["sql"].property_type, "string");
        assert_eq!(
            converted.properties["sql"].description.as_deref(),
            Some("SQL query")
        );
        assert_eq!(converted.properties["limit"].default, Some(Value::from(10)));
        assert_eq!(converted.additional_properties, Some(false));
    }

    #[test]
    fn test_convert_input_schema_nested_and_enum() {
        let schema = serde_json::json!({
            "type": "object",
            "required": ["mode", "filter"],
            "properties": {
                "mode": {"type": "string", "enum": ["fast", "safe"], "default": "safe"},
                "filter": {
                    "type": "array",
                    "items": {"type": "string", "pattern": "^[a-z]+$"},
                    "minItems": 1
                }
            }
        });
        let converted = convert_input_schema(&schema);
        let mode = &converted.properties["mode"];
        assert_eq!(
            mode.r#enum.as_ref().unwrap(),
            &vec![Value::from("fast"), Value::from("safe")]
        );
        assert_eq!(mode.default, Some(Value::from("safe")));
        let filter = &converted.properties["filter"];
        assert_eq!(filter.property_type, "array");
        assert_eq!(filter.min_items, Some(1));
        let items = filter.items.as_ref().unwrap();
        assert_eq!(items.property_type, "string");
        assert_eq!(items.pattern.as_deref(), Some("^[a-z]+$"));
    }

    #[test]
    fn test_convert_unknown_type_stays_unconstrained() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "custom": {"type": "custom_type"}
            }
        });
        let converted = convert_input_schema(&schema);
        assert_eq!(
            converted.properties["custom"].property_type, "",
            "an unrecognized type must not be forged into string"
        );
    }

    #[test]
    fn test_convert_union_type_stays_unconstrained() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "multi": {"type": ["string", "number"]},
                "single": {"type": ["string"]},
                "nullable": {"type": ["string", "null"]}
            }
        });
        let converted = convert_input_schema(&schema);
        assert_eq!(converted.properties["multi"].property_type, "");
        assert_eq!(converted.properties["nullable"].property_type, "");
        assert_eq!(converted.properties["single"].property_type, "string");
    }

    #[test]
    fn test_convert_composite_schema_stays_unconstrained() {
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "either": {"oneOf": [{"type": "string"}, {"type": "number"}]},
                "tagged": {"$ref": "#/$defs/Thing"}
            }
        });
        let converted = convert_input_schema(&schema);
        assert_eq!(converted.properties["either"].property_type, "");
        assert_eq!(converted.properties["tagged"].property_type, "");
        assert_eq!(
            converted.properties["tagged"].r#ref.as_deref(),
            Some("#/$defs/Thing")
        );
    }

    #[test]
    fn test_convert_empty_schema() {
        let converted = convert_input_schema(&Value::Null);
        assert_eq!(converted.r#type, "object");
        assert!(converted.properties.is_empty());
        assert!(converted.required.is_empty());
    }

    #[test]
    fn test_mcp_tool_to_tool() {
        let info = McpToolInfo {
            name: "query".into(),
            description: Some("Run SQL".into()),
            input_schema: Some(serde_json::json!({
                "type": "object",
                "properties": {"sql": {"type": "string"}}
            })),
            annotations: None,
        };
        let tool = mcp_tool_to_tool("db", &info);
        assert_eq!(tool.id, "mcp_db__query");
        assert_eq!(tool.name, "mcp_db__query");
        assert_eq!(tool.tool_type, ToolType::Mcp);
        assert_eq!(
            tool.config.as_ref().and_then(|c| c.get("server_name")),
            Some(&Value::from("db"))
        );
        assert_eq!(
            tool.config.as_ref().and_then(|c| c.get("mcp_tool_name")),
            Some(&Value::from("query"))
        );
        assert_eq!(
            tool.config.as_ref().and_then(|c| c.get("input_schema")),
            info.input_schema.as_ref()
        );
        assert!(tool.parameters.is_some());
    }

    #[test]
    fn test_sanitized_id() {
        assert_eq!(sanitize_id_component("My Server"), "my_server");
        assert_eq!(sanitize_id_component("query-tool.v1"), "query_tool_v1");
        assert_eq!(
            sanitized_mcp_tool_id("mcp_", "My Server", "query-tool"),
            "mcp_my_server__query_tool"
        );
    }

    #[test]
    fn test_registrar_max_tools_and_prefix() {
        use std::sync::Arc;
        use wf_types::tool::mcp_connection::*;

        let registry = ToolRegistry::new();
        let server_registry = Arc::new(crate::mcp::connection::McpServerRegistry::new());
        let config = McpServerConfig::Stdio(McpStdioConfig {
            base: McpServerConfigBase {
                disabled: None,
                timeout: Some(5),
                always_allow: None,
                disabled_tools: None,
                lifecycle: None,
                idle_timeout: None,
                health_check_interval: None,
                expected_catalog_fingerprint: None,
            },
            command: "echo".into(),
            args: None,
            cwd: None,
            env: None,
        });
        server_registry.register("db", config);
        server_registry.update_status(
            "db",
            wf_types::tool::mcp_connection::McpServerStatus::Connected,
        );
        server_registry.update_tools(
            "db",
            vec![
                McpToolInfo {
                    name: "one".into(),
                    description: None,
                    input_schema: None,
                    annotations: None,
                },
                McpToolInfo {
                    name: "two".into(),
                    description: None,
                    input_schema: None,
                    annotations: None,
                },
                McpToolInfo {
                    name: "three".into(),
                    description: None,
                    input_schema: None,
                    annotations: None,
                },
            ],
        );
        let manager = crate::mcp::connection::McpConnectionManager::new(server_registry);

        let registrar = McpToolsRegistrar::new(McpToolRegistrationOptions {
            max_tools: 2,
            tool_name_prefix: "mcp_".into(),
            ..Default::default()
        });
        let ids = registrar.register_mcp_tools(&registry, &manager, None);
        assert_eq!(
            ids.len(),
            2,
            "max_tools should cap registrations: {:?}",
            ids
        );
        assert_eq!(ids[0], "mcp_db__one");
        assert_eq!(ids[1], "mcp_db__three");

        assert!(registrar.is_tool_registered("mcp_db__one"));
        assert!(registry.get_tool("mcp_db__one").is_some());

        let unregistered = registrar.unregister_mcp_tools(&registry, None);
        assert_eq!(unregistered.len(), 2);
        assert!(registry.get_tool("mcp_db__one").is_none());
    }

    #[test]
    fn test_refresh_drops_stale_tools() {
        use std::sync::Arc;
        use wf_types::tool::mcp_connection::*;

        let registry = ToolRegistry::new();
        let server_registry = Arc::new(crate::mcp::connection::McpServerRegistry::new());
        let config = McpServerConfig::Stdio(McpStdioConfig {
            base: McpServerConfigBase {
                disabled: None,
                timeout: Some(5),
                always_allow: None,
                disabled_tools: None,
                lifecycle: None,
                idle_timeout: None,
                health_check_interval: None,
                expected_catalog_fingerprint: None,
            },
            command: "echo".into(),
            args: None,
            cwd: None,
            env: None,
        });
        server_registry.register("db", config);
        server_registry.update_status("db", McpServerStatus::Connected);
        server_registry.update_tools(
            "db",
            vec![
                McpToolInfo {
                    name: "one".into(),
                    description: None,
                    input_schema: None,
                    annotations: None,
                },
                McpToolInfo {
                    name: "two".into(),
                    description: None,
                    input_schema: None,
                    annotations: None,
                },
            ],
        );
        let manager = crate::mcp::connection::McpConnectionManager::new(server_registry.clone());
        let registrar = McpToolsRegistrar::new(McpToolRegistrationOptions {
            max_tools: usize::MAX,
            ..Default::default()
        });
        registrar.register_mcp_tools(&registry, &manager, None);
        assert!(registry.get_tool("mcp_db__two").is_some());

        server_registry.update_tools(
            "db",
            vec![McpToolInfo {
                name: "one".into(),
                description: None,
                input_schema: None,
                annotations: None,
            }],
        );
        registrar.refresh_server_tools(&registry, &manager, "db", None);
        assert!(registry.get_tool("mcp_db__one").is_some());
        assert!(registry.get_tool("mcp_db__two").is_none());
    }
}
