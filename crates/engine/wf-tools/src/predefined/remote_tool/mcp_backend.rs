//! MCP-backed explicit remote tools.
//!
//! Same `remote_*` surface as the CLI path, but transported over the
//! existing MCP connection manager instead of short subprocesses. Domain
//! semantics (naming, risk, connection allowlist, envelope projection,
//! error classification) are shared with the CLI path; only the transport
//! differs. Proxy mode stays on the CLI path in this stage.

use std::sync::Arc;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use wf_integration::remote_tool::{
    RemoteToolConfig, RemoteToolError, RemoteToolOutcome, RemoteToolSpec,
};

use super::{
    classify_outcome_failure, explicit_tool_id, invocation_error, parse_risk_level,
    RemoteOutcomeFailure, CONNECTION_PARAM,
};
use crate::executor::StatelessAsyncHandler;
use crate::mcp::connection::McpConnectionManager;
use crate::registry::ToolRegistry;
use wf_types::tool::{Tool, ToolMetadata, ToolType};

/// MCP-backed remote backend handle injected into tool handlers.
#[derive(Clone)]
pub struct McpRemoteBackend {
    manager: Arc<McpConnectionManager>,
    server: String,
    config: RemoteToolConfig,
}

impl McpRemoteBackend {
    pub fn new(
        manager: Arc<McpConnectionManager>,
        server: String,
        config: RemoteToolConfig,
    ) -> Self {
        Self {
            manager,
            server,
            config,
        }
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    pub fn config(&self) -> &RemoteToolConfig {
        &self.config
    }

    /// Re-discover server capabilities and return the fresh catalogue in
    /// the shared spec shape. Failures surface so the caller can warn and
    /// keep the previous tools instead of pruning on a transport blip.
    pub async fn refresh_specs(&self) -> Result<Vec<RemoteToolSpec>, crate::error::ToolError> {
        self.manager.discover_tools(&self.server).await?;
        Ok(self.list_specs())
    }

    /// Catalogue snapshot converted to the shared spec shape.
    /// Risk comes from MCP annotations through the shared codec so
    /// approval sees the same levels as the CLI path.
    pub fn list_specs(&self) -> Vec<RemoteToolSpec> {
        let tools = self
            .manager
            .registry()
            .get(&self.server)
            .map(|entry| entry.tools)
            .unwrap_or_default();
        tools
            .iter()
            .map(|info| {
                wf_integration::remote_tool::mcp::mcp_tool_to_spec(
                    &info.name,
                    info.description.as_deref(),
                    info.input_schema.clone().unwrap_or(Value::Null),
                    info.annotations.as_ref().and_then(|a| a.read_only),
                )
            })
            .collect()
    }

    /// Resolve the effective connection under the configured allowlist.
    pub fn select_connection(&self, requested: Option<&str>) -> Result<String, RemoteToolError> {
        let requested = requested.map(str::trim).filter(|name| !name.is_empty());
        let default = self
            .config
            .default_connection
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let selected = requested.or(default).ok_or(RemoteToolError::NoConnection)?;
        if let Some(allowlist) = self.config.connection_allowlist() {
            if !allowlist.iter().any(|name| name == selected) {
                return Err(RemoteToolError::Forbidden(selected.to_string()));
            }
        }
        Ok(selected.to_string())
    }

    /// Run one backend tool over MCP and decode to the shared outcome.
    pub async fn run_tool_with_cancel(
        &self,
        tool: &str,
        args: &Value,
        connection: Option<&str>,
        timeout_ms: Option<u64>,
        caller_timeout_ms: Option<u64>,
        cancellation: Option<CancellationToken>,
    ) -> Result<RemoteToolOutcome, RemoteToolError> {
        let connection = self.select_connection(connection)?;
        let (_declared, mut rest) = split_for_backend(args, connection.as_str());
        let inner = inner_timeout_ms(&self.config, &rest, timeout_ms, caller_timeout_ms);
        // The MCP backend requires `connection` per call; re-inject the
        // resolved value after allowlist enforcement.
        if let Some(object) = rest.as_object_mut() {
            object.insert("connection".to_string(), Value::String(connection.clone()));
        }
        let call = self
            .manager
            .call_tool_on_server(&self.server, tool, &rest, inner);
        let value = if let Some(token) = cancellation {
            if token.is_cancelled() {
                return Err(RemoteToolError::Io(
                    "remote-tool call cancelled".to_string(),
                ));
            }
            tokio::select! {
                biased;
                _ = token.cancelled() => {
                    return Err(RemoteToolError::Io(
                        "remote-tool call cancelled".to_string(),
                    ));
                }
                result = call => result.map_err(|e| map_tool_error(tool, e))?,
            }
        } else {
            call.await.map_err(|e| map_tool_error(tool, e))?
        };
        decode_call_tool_result(tool, &value)
    }
}

fn split_for_backend(args: &Value, _connection: &str) -> (Option<String>, Value) {
    let (connection, mut rest) = wf_integration::remote_tool::mcp::split_connection(args);
    if let Some(object) = rest.as_object_mut() {
        object.remove("connection");
    }
    (connection, rest)
}

fn inner_timeout_ms(
    config: &RemoteToolConfig,
    args: &Value,
    timeout_ms: Option<u64>,
    caller_timeout_ms: Option<u64>,
) -> u64 {
    let mut inner = timeout_ms
        .or(Some(config.timeout_ms))
        .unwrap_or(30_000)
        .max(1);
    if let Some(arg_timeout) = args.get("timeout_ms").and_then(Value::as_u64) {
        if arg_timeout > inner {
            inner = arg_timeout;
        }
    }
    if let Some(caller) = caller_timeout_ms.map(|timeout| timeout.max(1)) {
        inner = inner.min(caller);
    }
    inner
}

fn map_tool_error(tool: &str, error: crate::error::ToolError) -> RemoteToolError {
    use crate::error::ToolError;
    match error {
        ToolError::Timeout { timeout_ms, .. } => RemoteToolError::Timeout { timeout_ms },
        ToolError::Cancelled { .. } => {
            RemoteToolError::Io("remote-tool call cancelled".to_string())
        }
        ToolError::TransportError(reason)
        | ToolError::McpError(reason)
        | ToolError::ConnectionFailed { reason, .. }
        | ToolError::ExecutionError(reason) => {
            RemoteToolError::Io(format!("mcp backend unavailable for '{tool}': {reason}"))
        }
        ToolError::ValidationFailed(reason) => RemoteToolError::Protocol(reason),
        other => RemoteToolError::Io(format!("mcp backend failed for '{tool}': {other}")),
    }
}

fn decode_call_tool_result(
    tool: &str,
    value: &Value,
) -> Result<RemoteToolOutcome, RemoteToolError> {
    let texts: Vec<&str> = value
        .get("content")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    if item.get("type").and_then(Value::as_str) == Some("text") {
                        item.get("text").and_then(Value::as_str)
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let joined = texts.join("\n");
    if joined.trim().is_empty() {
        return Err(RemoteToolError::Protocol(format!(
            "mcp tool {tool} returned no text content"
        )));
    }
    wf_integration::remote_tool::mcp::decode_mcp_text(tool, &joined)
}

fn describe(spec: &RemoteToolSpec, default_connection: Option<&str>) -> String {
    match default_connection {
        Some(connection) => format!(
            "{} (remote tool via ssh-wrapper MCP on connection '{connection}' unless '{}' overrides it)",
            spec.description, CONNECTION_PARAM
        ),
        None => format!(
            "{} (remote tool via ssh-wrapper MCP; pass '{}' to select the backend connection)",
            spec.description, CONNECTION_PARAM
        ),
    }
}

fn explicit_tool(spec: &RemoteToolSpec, default_connection: Option<&str>) -> Tool {
    let mut schema = crate::mcp::registration::convert_input_schema(&spec.input_schema);
    schema.properties.insert(
        CONNECTION_PARAM.to_string(),
        wf_types::tool::ToolPropertySchema::typed("string"),
    );
    if let Some(property) = schema.properties.get_mut(CONNECTION_PARAM) {
        property.description =
            Some("Backend connection name (falls back to the configured default)".to_string());
    }
    let risk = parse_risk_level(&spec.risk_level);
    Tool {
        id: explicit_tool_id(&spec.name),
        name: explicit_tool_id(&spec.name),
        description: describe(spec, default_connection),
        tool_type: ToolType::Stateless,
        parameters: Some(schema),
        metadata: Some(ToolMetadata {
            category: Some("remote".to_string()),
            tags: Some(vec!["remote".to_string(), spec.name.clone()]),
            documentation_url: None,
            custom_fields: None,
            risk_level: Some(risk),
            auto_approvable: None,
            create_checkpoint: None,
            exposure: None,
        }),
        config: None,
        enabled: Some(true),
        strict: None,
        default_timeout_ms: None,
    }
}

fn success_value(
    tool_id: &str,
    backend_tool: &str,
    connection: Option<&str>,
    outcome: &RemoteToolOutcome,
) -> Value {
    serde_json::json!({
        "remote": true,
        "transport": "mcp",
        "tool": tool_id,
        "backend_tool": backend_tool,
        "connection": connection,
        "stdout": outcome.stdout,
        "stderr": outcome.stderr,
        "exitCode": outcome.exit_code,
        "data": outcome.data,
        "truncated": outcome.truncated,
        "output_path": outcome.output_path,
        "durationMs": outcome.duration_ms,
        "retryCount": outcome.retry_count,
    })
}

fn explicit_handler(
    backend: &McpRemoteBackend,
    tool_id: &str,
    backend_tool: &str,
) -> StatelessAsyncHandler {
    let backend = backend.clone();
    let tool_id = tool_id.to_string();
    let backend_tool = backend_tool.to_string();
    Arc::new(move |parameters: Value, ctx| {
        let backend = backend.clone();
        let tool_id = tool_id.clone();
        let backend_tool = backend_tool.clone();
        Box::pin(async move {
            let mut args = parameters;
            let connection = args
                .get(CONNECTION_PARAM)
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Some(object) = args.as_object_mut() {
                object.remove(CONNECTION_PARAM);
            }
            let cancellation = ctx.cancellation.clone();
            let outcome = backend
                .run_tool_with_cancel(
                    &backend_tool,
                    &args,
                    connection.as_deref(),
                    None,
                    None,
                    cancellation,
                )
                .await
                .map_err(|error| invocation_error(&tool_id, &error))?;
            if !outcome.success {
                return match classify_outcome_failure(&tool_id, &outcome) {
                    RemoteOutcomeFailure::Typed(error) => Err(error),
                    RemoteOutcomeFailure::Payload(value) => Ok(value),
                };
            }
            Ok(success_value(
                &tool_id,
                &backend_tool,
                connection.as_deref(),
                &outcome,
            ))
        })
    })
}

/// Register explicit tools from an already fetched catalogue over MCP.
/// Stale explicit ids absent from the catalogue are pruned like the CLI path.
pub fn register_remote_tools_from_mcp_specs(
    registry: &ToolRegistry,
    backend: &McpRemoteBackend,
    specs: &[RemoteToolSpec],
) -> usize {
    let default_connection = backend.config().default_connection.clone();
    let mut registered = 0;
    for spec in specs {
        let tool = explicit_tool(spec, default_connection.as_deref());
        let handler = explicit_handler(backend, &tool.id.clone(), &spec.name);
        registry.register_tool(tool);
        registry.register_stateless_async_handler(&explicit_tool_id(&spec.name), handler);
        registered += 1;
    }
    super::prune_stale_remote_tools(registry, specs);
    registered
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::connection::McpServerRegistry;

    fn backend() -> McpRemoteBackend {
        let registry = Arc::new(McpServerRegistry::new());
        let manager = Arc::new(McpConnectionManager::new(registry));
        McpRemoteBackend::new(
            manager,
            "ssh-wrapper-remote".to_string(),
            RemoteToolConfig {
                enabled: true,
                default_connection: Some("box".to_string()),
                ..RemoteToolConfig::default()
            },
        )
    }

    #[test]
    fn allowlist_rejects_unknown_connections() {
        let backend = backend();
        assert_eq!(
            backend.select_connection(Some("box")).expect("allowed"),
            "box"
        );
        assert!(backend.select_connection(Some("other")).is_err());
        assert!(backend.select_connection(None).is_ok());
    }

    #[test]
    fn registration_namespaces_backend_tools() {
        let backend = backend();
        let registry = ToolRegistry::new();
        let count = register_remote_tools_from_mcp_specs(
            &registry,
            &backend,
            &[RemoteToolSpec {
                name: "exec".to_string(),
                description: "Run".to_string(),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {"command": {"type": "string"}},
                }),
                risk_level: "execute".to_string(),
            }],
        );
        assert_eq!(count, 1);
        let tool = registry.get_tool("remote_exec").expect("registered");
        assert!(tool.description.contains("MCP"));
    }

    #[test]
    fn empty_text_is_a_protocol_error() {
        let error = decode_call_tool_result("exec", &serde_json::json!({"content": []}))
            .expect_err("must fail");
        assert!(!error.retryable());
    }

    #[test]
    fn envelope_text_decodes() {
        let outcome = decode_call_tool_result(
            "exec",
            &serde_json::json!({
                "content": [{"type": "text", "text": "{\"success\":true,\"tool\":\"exec\",\"stdout\":\"hi\",\"stderr\":\"\",\"durationMs\":1,\"truncated\":false,\"retryCount\":0}"}],
                "isError": false,
            }),
        )
        .expect("decodes");
        assert!(outcome.success);
        assert_eq!(outcome.stdout, "hi");
    }
}
