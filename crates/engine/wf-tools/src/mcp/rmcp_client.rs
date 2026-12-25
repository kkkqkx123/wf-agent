//! rmcp-backed MCP client adapter.
//!
//! This module replaces the previously hand-rolled JSON-RPC client and the
//! stdio / SSE / streamable-HTTP transports with the official `rmcp` crate.
//! The framework-facing surface (`RmcpClient`) keeps the same method shapes
//! the connection manager relied on, so `McpConnectionManager` only swaps its
//! inner client type.
//!
//! Responsibilities of this module:
//! - build an `rmcp` transport from an `McpServerConfig`;
//! - drive the handshake with `ClientLifecycleMode::Auto` (preferring the
//!   latest protocol version while falling back to the legacy `2024-11-05`
//!   handshake for older servers);
//! - expose capability calls (`list_*`, `call_tool`, `read_resource`) that map
//!   rmcp model types onto the framework's internal types;
//! - forward server notifications to an in-process channel so the connection
//!   manager can invalidate metadata and re-register tools.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, ClientCapabilities, ClientConfig, Implementation, JsonObject,
    ProtocolVersion, ReadResourceRequestParams, Resource, ResourceContents, ResourceTemplate, Tool,
};
use rmcp::service::{
    ClientLifecycleMode, NotificationContext, RoleClient, RunningService, ServiceError,
};
use rmcp::transport::{
    streamable_http_client::StreamableHttpClientTransportConfig, ConfigureCommandExt,
    StreamableHttpClientTransport, TokioChildProcess,
};
use rmcp::{serve_client_with_lifecycle, ClientHandler};
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::mpsc;

use wf_types::tool::mcp_connection::{McpServerConfig, McpStdioConfig, McpStreamableHttpConfig};
use wf_types::Metadata;

use crate::error::{ToolError, ToolResult};

/// Alias for the concrete rmcp service type managed by [`RmcpClient`].
type RmcpService = RunningService<RoleClient, WfClientHandler>;

/// Framework-internal representation of a discovered tool, preserved from the
/// previous client implementation so registration/metadata keep working.
/// Annotations are hints only and never drive allow decisions by themselves;
/// domain policy decides, annotations only inform risk mapping.
#[derive(Debug, Clone)]
pub struct McpToolInfo {
    pub name: String,
    pub description: Option<String>,
    pub input_schema: Option<Value>,
    pub annotations: Option<McpToolAnnotations>,
}

/// Subset of MCP tool annotations relevant to risk and retry mapping.
///
/// `idempotent` decides whether a call may be replayed after a recoverable
/// failure, and `open_world` separates tools that stay inside this machine
/// from tools that reach into an open world of external entities. Both are
/// hints: nothing here authorizes a call on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct McpToolAnnotations {
    pub read_only: Option<bool>,
    pub destructive: Option<bool>,
    pub idempotent: Option<bool>,
    pub open_world: Option<bool>,
}

/// Server-initiated notifications surfaced to the connection manager.
///
/// The handler forwards every relevant rmcp callback into this enum; the
/// connection manager drains the channel and reacts (e.g. re-discover
/// capabilities on a list-changed event).
#[derive(Debug, Clone, Copy)]
pub enum McpsNotification {
    ToolListChanged,
    ResourceListChanged,
    PromptListChanged,
}

/// Client handler injected into the rmcp service.
///
/// It advertises the framework identity during `initialize` and forwards
/// server notifications onto an mpsc channel owned by the surrounding
/// [`RmcpClient`].
#[derive(Clone)]
pub struct WfClientHandler {
    notify_tx: mpsc::Sender<McpsNotification>,
}

impl WfClientHandler {
    fn new(notify_tx: mpsc::Sender<McpsNotification>) -> Self {
        Self { notify_tx }
    }
}

impl ClientHandler for WfClientHandler {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("wf-tools", env!("CARGO_PKG_VERSION")),
        )
    }

    async fn on_tool_list_changed(&self, _ctx: NotificationContext<RoleClient>) {
        let _ = self.notify_tx.send(McpsNotification::ToolListChanged).await;
    }

    async fn on_resource_list_changed(&self, _ctx: NotificationContext<RoleClient>) {
        let _ = self
            .notify_tx
            .send(McpsNotification::ResourceListChanged)
            .await;
    }

    async fn on_prompt_list_changed(&self, _ctx: NotificationContext<RoleClient>) {
        let _ = self
            .notify_tx
            .send(McpsNotification::PromptListChanged)
            .await;
    }
}

/// A live MCP connection backed by an rmcp `RunningService`.
pub struct RmcpClient {
    server_name: String,
    service: OnceLock<Arc<RmcpService>>,
    notify_rx: std::sync::Mutex<Option<mpsc::Receiver<McpsNotification>>>,
}

impl RmcpClient {
    pub fn new(server_name: impl Into<String>) -> Self {
        Self {
            server_name: server_name.into(),
            service: OnceLock::new(),
            notify_rx: std::sync::Mutex::new(None),
        }
    }

    /// Build the transport, perform the handshake and store the running
    /// service. Returns an error if already connected or the handshake fails.
    /// Route-only proxies use this path; authenticated proxies go through
    /// `connect_with_proxy_credential` with an explicitly resolved credential.
    pub async fn connect(&self, config: &McpServerConfig) -> ToolResult<()> {
        self.connect_with_proxy_credential(config, None).await
    }

    /// Trigger shutdown via the cancellation token. The background task is
    /// torn down asynchronously by the running service's drop guard.
    pub async fn disconnect(&self) -> ToolResult<()> {
        if let Some(service) = self.service.get() {
            service.cancellation_token().cancel();
        }
        // Dropping the receiver ends the notification pump task.
        *self.notify_rx.lock().unwrap() = None;
        Ok(())
    }

    pub fn is_connected(&self) -> bool {
        self.service.get().map(|s| !s.is_closed()).unwrap_or(false)
    }

    /// Server instructions returned during `initialize` (if any).
    pub fn instructions(&self) -> Option<String> {
        self.service
            .get()
            .and_then(|s| s.peer().peer_info())
            .and_then(|info| info.instructions.clone())
    }

    pub async fn call_tool(
        &self,
        tool_name: &str,
        arguments: &Value,
        timeout_ms: u64,
    ) -> ToolResult<Value> {
        let service = self.require_connected()?;
        let arguments = match arguments {
            Value::Null => JsonObject::new(),
            Value::Object(map) => map.clone(),
            other => {
                return Err(ToolError::ValidationFailed(format!(
                    "MCP tool arguments must be a JSON object, got {}",
                    json_type_name(other)
                )));
            }
        };
        let params = CallToolRequestParams::new(tool_name.to_string()).with_arguments(arguments);

        match tokio::time::timeout(Duration::from_millis(timeout_ms), service.call_tool(params))
            .await
        {
            Ok(Ok(result)) => Ok(serde_json::to_value(result)?),
            Ok(Err(e)) => Err(map_service_error(&self.server_name, e)),
            Err(_) => Err(ToolError::Timeout {
                tool_id: tool_name.to_string(),
                timeout_ms,
            }),
        }
    }

    pub async fn list_tools(&self, timeout_ms: u64) -> ToolResult<Vec<McpToolInfo>> {
        let service = self.require_connected()?;
        match tokio::time::timeout(Duration::from_millis(timeout_ms), service.list_all_tools())
            .await
        {
            Ok(Ok(tools)) => Ok(tools.into_iter().map(tool_to_info).collect()),
            Ok(Err(e)) => Err(map_service_error(&self.server_name, e)),
            Err(_) => Err(ToolError::Timeout {
                tool_id: self.server_name.clone(),
                timeout_ms,
            }),
        }
    }

    pub async fn list_resources(
        &self,
        timeout_ms: u64,
    ) -> ToolResult<Vec<wf_types::tool::McpResource>> {
        let service = self.require_connected()?;
        match tokio::time::timeout(
            Duration::from_millis(timeout_ms),
            service.list_all_resources(),
        )
        .await
        {
            Ok(Ok(resources)) => Ok(resources.into_iter().map(resource_to_info).collect()),
            Ok(Err(e)) => Err(map_service_error(&self.server_name, e)),
            Err(_) => Err(ToolError::Timeout {
                tool_id: self.server_name.clone(),
                timeout_ms,
            }),
        }
    }

    pub async fn list_resource_templates(
        &self,
        timeout_ms: u64,
    ) -> ToolResult<Vec<wf_types::tool::McpResourceTemplate>> {
        let service = self.require_connected()?;
        match tokio::time::timeout(
            Duration::from_millis(timeout_ms),
            service.list_all_resource_templates(),
        )
        .await
        {
            Ok(Ok(templates)) => Ok(templates.into_iter().map(template_to_info).collect()),
            Ok(Err(e)) => Err(map_service_error(&self.server_name, e)),
            Err(_) => Err(ToolError::Timeout {
                tool_id: self.server_name.clone(),
                timeout_ms,
            }),
        }
    }

    pub async fn read_resource(
        &self,
        uri: &str,
        timeout_ms: u64,
    ) -> ToolResult<wf_types::tool::McpResourceReadResult> {
        let service = self.require_connected()?;
        let params = ReadResourceRequestParams::new(uri.to_string());
        match tokio::time::timeout(
            Duration::from_millis(timeout_ms),
            service.read_resource(params),
        )
        .await
        {
            Ok(Ok(result)) => Ok(read_result_to_result(result)),
            Ok(Err(e)) => Err(map_service_error(&self.server_name, e)),
            Err(_) => Err(ToolError::Timeout {
                tool_id: self.server_name.clone(),
                timeout_ms,
            }),
        }
    }

    /// Drain server notifications and invoke `on_changed` whenever a list
    /// changed, so the connection manager can re-discover capabilities and
    /// refresh registered tools.
    pub async fn run_notification_pump(&self, on_changed: Arc<dyn Fn(&str) + Send + Sync>) {
        let mut rx = self.notify_rx.lock().unwrap().take();
        let Some(rx) = &mut rx else {
            return;
        };
        while let Some(notif) = rx.recv().await {
            match notif {
                McpsNotification::ToolListChanged
                | McpsNotification::ResourceListChanged
                | McpsNotification::PromptListChanged => {
                    on_changed(&self.server_name);
                }
            }
        }
    }

    /// Build the transport with an explicitly resolved proxy credential.
    ///
    /// `proxy_credential` carries the stored username and password for the
    /// configured route; `None` means anonymous. Hosts resolve it from the
    /// shared credential store before calling, so this client never reads
    /// the store itself.
    pub async fn connect_with_proxy_credential(
        &self,
        config: &McpServerConfig,
        proxy_credential: Option<(String, String)>,
    ) -> ToolResult<()> {
        let (notify_tx, notify_rx) = mpsc::channel(64);
        let handler = WfClientHandler::new(notify_tx);
        let lifecycle = ClientLifecycleMode::Auto {
            preferred_versions: vec![ProtocolVersion::LATEST],
            legacy_version: Some(ProtocolVersion::V_2024_11_05),
        };
        let service = match config {
            McpServerConfig::Stdio(c) => {
                let command = build_stdio_command(c)?;
                let child = TokioChildProcess::new(command).map_err(|e| {
                    ToolError::TransportError(format!("failed to spawn MCP server process: {e}"))
                })?;
                serve_client_with_lifecycle(handler, child, lifecycle)
                    .await
                    .map_err(|e| map_init_error(&self.server_name, e))?
            }
            McpServerConfig::StreamableHttp(c) => {
                let client = build_http_client(
                    c,
                    proxy_credential
                        .as_ref()
                        .map(|(u, p)| (u.as_str(), p.as_str())),
                )?;
                let transport_config = StreamableHttpClientTransportConfig::with_uri(c.url.clone());
                let transport =
                    StreamableHttpClientTransport::with_client(client, transport_config);
                serve_client_with_lifecycle(handler, transport, lifecycle)
                    .await
                    .map_err(|e| map_init_error(&self.server_name, e))?
            }
        };
        self.service
            .set(Arc::new(service))
            .map_err(|_| ToolError::Internal("MCP client already connected".into()))?;
        *self.notify_rx.lock().unwrap() = Some(notify_rx);
        Ok(())
    }

    fn require_connected(&self) -> ToolResult<&Arc<RmcpService>> {
        self.service.get().ok_or_else(|| {
            ToolError::McpError(format!("MCP server '{}' not connected", self.server_name))
        })
    }
}

/// Parent-environment keys a stdio MCP child may keep. Everything else
/// is dropped: the child is a third-party process and must not inherit
/// host credentials (API keys, cloud tokens, proxy secrets) by default.
/// Operator-declared `env` entries overlay this list. The list itself is
/// the shared minimal-environment whitelist owned by the sandbox gateway
/// so stdio children, sandboxed commands and PTY sessions cannot drift.
const STDIO_ENV_KEEP: &[&str] = wf_sandbox::cmd::MINIMAL_ENV_KEEP;

/// Build a tokio command for a stdio server, applying args / cwd / env.
///
/// The environment starts from an empty slate: only [`STDIO_ENV_KEEP`]
/// entries carry over from the parent (with a sane default PATH when the
/// parent has none on Unix), then the configured `env` overlays them.
fn build_stdio_command(c: &McpStdioConfig) -> ToolResult<Command> {
    let entries = stdio_env_entries(c);
    let command = Command::new(&c.command).configure(|cmd| {
        if let Some(args) = &c.args {
            cmd.args(args);
        }
        if let Some(cwd) = &c.cwd {
            cmd.current_dir(cwd);
        }
        cmd.env_clear();
        for (key, value) in entries {
            cmd.env(key, value);
        }
    });
    Ok(command)
}

/// The explicit environment a stdio child receives after the clear:
/// whitelisted parent carry-overs, then the configured overlay. A pure
/// function of the config and the parent environment so tests can
/// assert the exact surface without spawning.
fn stdio_env_entries(c: &McpStdioConfig) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = STDIO_ENV_KEEP
        .iter()
        .filter_map(|key| std::env::var(key).ok().map(|v| ((*key).to_string(), v)))
        .collect();
    #[cfg(unix)]
    if !entries.iter().any(|(key, _)| key == "PATH") {
        entries.push((
            "PATH".to_string(),
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_string(),
        ));
    }
    if let Some(env) = &c.env {
        entries.extend(metadata_to_pairs(env));
    }
    entries
}

/// Expand `${VAR}` references in a configured header value from the
/// process environment. A missing variable is an error: sending the
/// literal reference would leak configuration shape and silently fail
/// authentication downstream.
fn expand_env_refs(value: &str) -> Result<String, String> {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            return Err("unterminated '${' in MCP header value".to_string());
        };
        let name = &after[..end];
        if name.is_empty()
            || !name
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
            || !name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        {
            return Err(format!("invalid environment variable name '{name}'"));
        }
        match std::env::var(name) {
            Ok(v) => out.push_str(&v),
            Err(_) => return Err(format!("environment variable '{name}' is not set")),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Reject a streamable-HTTP server URL carrying inline userinfo: secrets
/// belong in headers via `${VAR}` references, not in persisted URLs.
fn reject_url_userinfo(url: &str) -> ToolResult<()> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|_| ToolError::TransportError("invalid MCP server URL".to_string()))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ToolError::TransportError(
            "MCP server URL must not embed credentials; use a header with a ${VAR} reference instead"
                .to_string(),
        ));
    }
    Ok(())
}

/// Build a reqwest client carrying the configured default headers and the
/// explicit proxy route. Persisted routes are route-only; a stored
/// credential composes transiently when supplied.
fn build_http_client(
    c: &McpStreamableHttpConfig,
    proxy_credential: Option<(&str, &str)>,
) -> ToolResult<reqwest::Client> {
    reject_url_userinfo(&c.url)?;
    if let Some(route) = c.proxy.as_deref() {
        llm_proxy::reject_userinfo(route).map_err(|_| {
            ToolError::TransportError(
                "MCP proxy must be route-only; store credentials as a proxy credential instead"
                    .to_string(),
            )
        })?;
    }
    let effective_proxy: Option<String> = match (c.proxy.as_deref(), proxy_credential) {
        (Some(route), Some((username, password))) => Some(
            llm_proxy::compose_proxy_url(route, username, password).map_err(|_| {
                ToolError::TransportError("invalid MCP proxy configuration".to_string())
            })?,
        ),
        (Some(route), None) => Some(route.to_string()),
        (None, _) => None,
    };
    let no_proxy: Vec<String> = c.no_proxy.clone().unwrap_or_default();
    // Funnel through the shared proxy construction so scheme support and
    // credential-hiding match the LLM transports instead of drifting.
    let mut proxy_error: Option<String> = None;
    let mut builder = reqwest::Client::builder();
    if let Some(headers) = &c.headers {
        let mut header_map = reqwest::header::HeaderMap::new();
        for (key, value) in metadata_to_pairs(headers) {
            // ${VAR} expansion failures abort the build (fail-closed): a
            // literal reference must never reach the wire.
            let value = expand_env_refs(&value).map_err(|reason| {
                ToolError::TransportError(format!("MCP header '{key}': {reason}"))
            })?;
            if let (Ok(name), Ok(val)) = (
                reqwest::header::HeaderName::from_bytes(key.as_bytes()),
                reqwest::header::HeaderValue::from_str(&value),
            ) {
                header_map.insert(name, val);
            }
        }
        builder = builder.default_headers(header_map);
    }
    if let Some(proxy_url) = effective_proxy.as_deref() {
        let proxy = llm_proxy::build_proxy(proxy_url, &no_proxy).map_err(|err| {
            proxy_error = Some(err.to_string());
            ToolError::TransportError(proxy_error.clone().unwrap_or_default())
        })?;
        builder = builder.proxy(proxy);
    }
    builder.build().map_err(ToolError::HttpError)
}

/// Flatten a metadata map into string key/value pairs (numbers and booleans
/// are stringified so they can be used as env vars or header values).
fn metadata_to_pairs(m: &Metadata) -> Vec<(String, String)> {
    m.iter()
        .filter_map(|(k, v)| {
            let value = match v {
                Value::String(s) => Some(s.clone()),
                Value::Bool(b) => Some(b.to_string()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            }?;
            Some((k.clone(), value))
        })
        .collect()
}

fn tool_to_info(tool: Tool) -> McpToolInfo {
    McpToolInfo {
        name: tool.name.to_string(),
        description: tool.description.map(|d| d.to_string()),
        input_schema: Some(Value::Object((*tool.input_schema).clone())),
        annotations: tool.annotations.as_ref().map(|a| McpToolAnnotations {
            read_only: a.read_only_hint,
            destructive: a.destructive_hint,
            idempotent: a.idempotent_hint,
            open_world: a.open_world_hint,
        }),
    }
}

fn resource_to_info(r: Resource) -> wf_types::tool::McpResource {
    wf_types::tool::McpResource {
        uri: r.uri,
        name: r.name,
        description: r.description,
        mime_type: r.mime_type,
    }
}

fn template_to_info(t: ResourceTemplate) -> wf_types::tool::McpResourceTemplate {
    wf_types::tool::McpResourceTemplate {
        uri_template: t.uri_template,
        name: t.name,
        description: t.description,
        mime_type: t.mime_type,
    }
}

fn read_result_to_result(
    r: rmcp::model::ReadResourceResult,
) -> wf_types::tool::McpResourceReadResult {
    wf_types::tool::McpResourceReadResult {
        contents: r
            .contents
            .into_iter()
            .filter_map(|content| match content {
                ResourceContents::TextResourceContents {
                    uri,
                    mime_type,
                    text,
                    ..
                } => Some(wf_types::tool::McpResourceContent {
                    uri,
                    mime_type,
                    text: Some(text),
                    blob: None,
                    raw: None,
                }),
                ResourceContents::BlobResourceContents {
                    uri,
                    mime_type,
                    blob,
                    ..
                } => Some(wf_types::tool::McpResourceContent {
                    uri,
                    mime_type,
                    text: None,
                    blob: Some(blob),
                    raw: None,
                }),
                other => {
                    let raw = serde_json::to_value(&other).ok()?;
                    Some(wf_types::tool::McpResourceContent {
                        uri: raw
                            .get("uri")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        mime_type: raw
                            .get("mimeType")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        text: None,
                        blob: None,
                        raw: Some(raw),
                    })
                }
            })
            .collect(),
    }
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn map_service_error(server: &str, e: ServiceError) -> ToolError {
    match e {
        ServiceError::McpError(m) => ToolError::McpError(m.to_string()),
        ServiceError::TransportSend(d) => ToolError::TransportError(d.to_string()),
        ServiceError::TransportClosed => ToolError::TransportError("transport closed".into()),
        ServiceError::Timeout { timeout } => ToolError::Timeout {
            tool_id: server.to_string(),
            timeout_ms: timeout.as_millis() as u64,
        },
        ServiceError::Cancelled { reason } => ToolError::ConnectionFailed {
            server: server.to_string(),
            reason: reason.unwrap_or_default(),
        },
        _ => ToolError::McpError(e.to_string()),
    }
}

fn map_init_error(server: &str, e: rmcp::service::ClientInitializeError) -> ToolError {
    ToolError::ConnectionFailed {
        server: server.to_string(),
        reason: e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::tool::mcp_connection::McpServerConfigBase;

    #[test]
    fn env_refs_expand_and_fail_closed() {
        std::env::set_var("WF_AGENT_TEST_TOKEN", "s3cr3t");
        assert_eq!(
            expand_env_refs("Bearer ${WF_AGENT_TEST_TOKEN}").expect("expands"),
            "Bearer s3cr3t"
        );
        assert_eq!(
            expand_env_refs("plain value").expect("plain"),
            "plain value"
        );
        assert_eq!(expand_env_refs("cost $5").expect("bare dollar"), "cost $5");
        let missing = expand_env_refs("Bearer ${WF_AGENT_TEST_MISSING_9Z}")
            .expect_err("missing var must fail");
        assert!(missing.contains("WF_AGENT_TEST_MISSING_9Z"), "{missing}");
        assert!(expand_env_refs("Bearer ${OPEN").is_err());
        std::env::remove_var("WF_AGENT_TEST_TOKEN");
    }

    #[test]
    fn url_userinfo_is_rejected() {
        assert!(reject_url_userinfo("https://svc:pass@endpoint.test/mcp").is_err());
        assert!(reject_url_userinfo("https://endpoint.test/mcp").is_ok());
        assert!(reject_url_userinfo("http://127.0.0.1:9/mcp").is_ok());
    }

    #[test]
    fn stdio_command_drops_parent_secrets_but_keeps_whitelist_and_overlay() {
        std::env::set_var("WF_AGENT_PARENT_SECRET", "must-not-leak");
        let mut env = wf_types::Metadata::new();
        env.insert(
            "EXPLICIT_OVERLAY".to_string(),
            Value::String("declared".to_string()),
        );
        let config = McpStdioConfig {
            base: McpServerConfigBase {
                disabled: None,
                timeout: None,
                always_allow: None,
                disabled_tools: None,
                lifecycle: None,
                idle_timeout: None,
                health_check_interval: None,
                expected_catalog_fingerprint: None,
            },
            command: "echo".to_string(),
            args: None,
            cwd: None,
            env: Some(env),
        };
        let explicit: Vec<String> = stdio_env_entries(&config)
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        assert!(
            !explicit
                .iter()
                .any(|kv| kv.starts_with("WF_AGENT_PARENT_SECRET")),
            "parent secret must not be an explicit child env: {explicit:?}"
        );
        assert!(
            explicit.iter().any(|kv| kv == "EXPLICIT_OVERLAY=declared"),
            "operator overlay must be present: {explicit:?}"
        );
        assert!(
            explicit.iter().any(|kv| kv.starts_with("PATH=")),
            "PATH must carry over: {explicit:?}"
        );
        std::env::remove_var("WF_AGENT_PARENT_SECRET");
    }

    #[test]
    fn http_client_rejects_missing_header_env_var() {
        let mut headers = wf_types::Metadata::new();
        headers.insert(
            "Authorization".to_string(),
            Value::String("Bearer ${WF_AGENT_TEST_MISSING_9Z}".to_string()),
        );
        let config = McpStreamableHttpConfig {
            base: McpServerConfigBase {
                disabled: None,
                timeout: None,
                always_allow: None,
                disabled_tools: None,
                lifecycle: None,
                idle_timeout: None,
                health_check_interval: None,
                expected_catalog_fingerprint: None,
            },
            url: "http://127.0.0.1:9/mcp".to_string(),
            headers: Some(headers),
            proxy: None,
            no_proxy: None,
        };
        let err = build_http_client(&config, None).expect_err("missing env var must fail");
        assert!(
            err.to_string().contains("WF_AGENT_TEST_MISSING_9Z"),
            "{err}"
        );
    }
}
