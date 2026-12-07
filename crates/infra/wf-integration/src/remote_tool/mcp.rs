//! MCP backend for the remote-tool integration.
//!
//! Pure transport selection, policy and envelope codec for the
//! `ssh-wrapper mcp-serve` contract. No `rmcp` dependency lives here and
//! nothing knows the tool registry: the engine binds this to its existing
//! MCP connection manager. Connection allowlist policy stays in the parent
//! config; this module only carries transport and profile facts.

use serde::{Deserialize, Serialize};

use super::error::RemoteToolError;
use super::types::{RemoteToolFailure, RemoteToolOutcome, RemoteToolSpec};

/// How the MCP server is reached. Managed HTTP reuses the caller-supplied
/// URL produced by a sidecar; no supervision lives in this module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RemoteToolMcpTransport {
    /// Spawn `mcp-serve --transport stdio` as a child process.
    #[default]
    Stdio,
    /// Connect to an already listening `/mcp` endpoint.
    #[serde(alias = "http", alias = "streamable-http")]
    StreamableHttp,
}

/// Capability profile mirrored from the backend. Unknown values fail
/// closed to read-only on the backend itself; this side defaults the same
/// way so intent never widens silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RemoteToolMcpProfile {
    Full,
    #[default]
    ReadOnly,
}

impl RemoteToolMcpProfile {
    /// Backend flag spelling.
    pub fn as_flag(self) -> &'static str {
        match self {
            RemoteToolMcpProfile::Full => "full",
            RemoteToolMcpProfile::ReadOnly => "readonly",
        }
    }
}

/// MCP section of the remote-tool configuration. Lives under
/// `[remote_tool.mcp]`; connection policy stays in the parent config.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteToolMcpConfig {
    /// Master switch for the MCP backend. Off keeps the CLI path.
    pub enabled: bool,
    /// Transport to the MCP server.
    pub transport: RemoteToolMcpTransport,
    /// Capability profile handed to `mcp-serve`.
    pub profile: RemoteToolMcpProfile,
    /// Tool allowlist intersected with the profile on the backend.
    /// `None` means the profile set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_tools: Option<Vec<String>>,
    /// Logical MCP server name used by the engine connection manager.
    pub server_name: String,
    /// Endpoint for streamable HTTP (the `/mcp` URL). Ignored for stdio.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Bound for the initial MCP handshake in milliseconds.
    pub startup_timeout_ms: u64,
}

/// Default handshake bound in milliseconds.
pub const DEFAULT_MCP_STARTUP_TIMEOUT_MS: u64 = 15_000;
/// Default logical server name for the remote backend.
pub const DEFAULT_MCP_SERVER_NAME: &str = "ssh-wrapper-remote";

impl Default for RemoteToolMcpConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            transport: RemoteToolMcpTransport::Stdio,
            profile: RemoteToolMcpProfile::ReadOnly,
            allow_tools: None,
            server_name: DEFAULT_MCP_SERVER_NAME.to_string(),
            url: None,
            startup_timeout_ms: DEFAULT_MCP_STARTUP_TIMEOUT_MS,
        }
    }
}

impl RemoteToolMcpConfig {
    /// Fail-closed validation shared by every config source.
    pub fn validate(&self) -> Result<(), String> {
        if self.server_name.trim().is_empty() {
            return Err("remote-tool mcp serverName must not be blank".to_string());
        }
        if self.startup_timeout_ms < 1 {
            return Err("remote-tool mcp startupTimeoutMs must be at least 1".to_string());
        }
        if let Some(allow) = self.allow_tools.as_deref() {
            if allow.iter().any(|name| name.trim().is_empty()) {
                return Err("remote-tool mcp allowTools must not contain blanks".to_string());
            }
        }
        if matches!(
            self.transport,
            RemoteToolMcpTransport::StreamableHttp
        ) && self
            .url
            .as_deref()
            .is_none_or(|url| url.trim().is_empty())
        {
            return Err("remote-tool mcp url is required for streamable-http transport".to_string());
        }
        Ok(())
    }

    /// Effective allowlist: trimmed, non-empty entries only.
    pub fn effective_allow_tools(&self) -> Option<Vec<String>> {
        self.allow_tools.clone().map(|names| {
            names
                .into_iter()
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
        }).filter(|names| !names.is_empty())
    }

    /// Arguments for `mcp-serve --transport stdio` after the binary.
    /// Scalar flags only; no tool arguments ever appear here.
    pub fn stdio_args(
        &self,
        config_path: Option<&str>,
    ) -> Vec<String> {
        let mut args = vec![
            "mcp-serve".to_string(),
            "--transport".to_string(),
            "stdio".to_string(),
            "--profile".to_string(),
            self.profile.as_flag().to_string(),
        ];
        if let Some(path) = config_path.map(str::trim).filter(|p| !p.is_empty()) {
            args.push("--config".to_string());
            args.push(path.to_string());
        }
        if let Some(allow) = self.effective_allow_tools() {
            args.push("--allow-tools".to_string());
            args.push(allow.join(","));
        }
        args
    }
}

/// Map MCP tool annotations to the backend risk string.
/// Read-only stays read-only; everything else fails closed to execute,
/// matching the CLI risk mapping for unknown levels.
pub fn mcp_annotations_to_risk(read_only: Option<bool>) -> &'static str {
    if read_only == Some(true) {
        "read_only"
    } else {
        "execute"
    }
}

/// Convert one MCP tool entry to the shared catalogue spec.
/// The injected `connection` parameter is preserved: the MCP backend
/// requires it per call, unlike the CLI `--conn` flag.
pub fn mcp_tool_to_spec(
    name: &str,
    description: Option<&str>,
    input_schema: serde_json::Value,
    read_only: Option<bool>,
) -> RemoteToolSpec {
    RemoteToolSpec {
        name: name.to_string(),
        description: description.unwrap_or_default().to_string(),
        input_schema,
        risk_level: mcp_annotations_to_risk(read_only).to_string(),
    }
}

/// Split the model-facing `connection` parameter from tool arguments.
/// Returns the connection name plus the arguments without it.
pub fn split_connection(args: &serde_json::Value) -> (Option<String>, serde_json::Value) {
    let mut rest = args.clone();
    let connection = rest
        .get("connection")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    if let Some(object) = rest.as_object_mut() {
        object.remove("connection");
    }
    (connection, rest)
}

/// Decode one MCP text block into the shared outcome shape.
/// Prefers the full tool envelope, then the compact policy error object,
/// and finally degrades plain text to a protocol failure.
pub fn decode_mcp_text(tool: &str, text: &str) -> Result<RemoteToolOutcome, RemoteToolError> {
    if let Ok(outcome) = serde_json::from_str::<RemoteToolOutcome>(text) {
        if outcome.tool == tool || outcome.tool.is_empty() {
            return Ok(outcome);
        }
        return Ok(outcome);
    }
    if let Ok(wrapper) = serde_json::from_str::<serde_json::Value>(text) {
        if let Some(error) = wrapper.get("error") {
            let code = error
                .get("code")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("backend_error");
            let message = error
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("remote tool reported failure");
            return Ok(RemoteToolOutcome {
                success: false,
                tool: tool.to_string(),
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
                data: None,
                error: Some(RemoteToolFailure {
                    code: code.to_string(),
                    message: message.to_string(),
                    retryable: false,
                    hint: None,
                }),
                duration_ms: 0,
                truncated: false,
                retry_count: 0,
                output_path: None,
            });
        }
    }
    Err(RemoteToolError::Protocol(format!(
        "mcp tool {tool} returned undecodable output: {}",
        text.chars().take(300).collect::<String>()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_stay_disabled_read_only() {
        let config = RemoteToolMcpConfig::default();
        assert!(!config.enabled);
        assert_eq!(config.transport, RemoteToolMcpTransport::Stdio);
        assert_eq!(config.profile, RemoteToolMcpProfile::ReadOnly);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn http_requires_url() {
        let config = RemoteToolMcpConfig {
            transport: RemoteToolMcpTransport::StreamableHttp,
            url: None,
            ..RemoteToolMcpConfig::default()
        };
        assert!(config.validate().is_err());
        let config = RemoteToolMcpConfig {
            transport: RemoteToolMcpTransport::StreamableHttp,
            url: Some("http://127.0.0.1:9100/mcp".to_string()),
            ..RemoteToolMcpConfig::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn stdio_args_carry_only_scalars() {
        let config = RemoteToolMcpConfig {
            profile: RemoteToolMcpProfile::Full,
            allow_tools: Some(vec!["exec".to_string(), "read_file".to_string()]),
            ..RemoteToolMcpConfig::default()
        };
        let args = config.stdio_args(Some("/etc/wf/ssh.toml"));
        assert!(args.contains(&"mcp-serve".to_string()));
        assert!(args.contains(&"full".to_string()));
        assert!(args.contains(&"--allow-tools".to_string()));
    }

    #[test]
    fn annotations_fail_closed_to_execute() {
        assert_eq!(mcp_annotations_to_risk(Some(true)), "read_only");
        assert_eq!(mcp_annotations_to_risk(Some(false)), "execute");
        assert_eq!(mcp_annotations_to_risk(None), "execute");
    }

    #[test]
    fn text_decodes_full_envelope_first() {
        let outcome = decode_mcp_text(
            "exec",
            r#"{"success":true,"tool":"exec","stdout":"hi","stderr":"","durationMs":3,"truncated":false,"retryCount":0}"#,
        )
        .expect("decodes");
        assert!(outcome.success);
        assert_eq!(outcome.stdout, "hi");
    }

    #[test]
    fn text_decodes_compact_policy_errors() {
        let outcome = decode_mcp_text(
            "exec",
            r#"{"error":{"code":"tool_disabled","message":"disabled"}}"#,
        )
        .expect("decodes");
        assert!(!outcome.success);
        assert_eq!(outcome.error.as_ref().unwrap().code, "tool_disabled");
    }

    #[test]
    fn plain_text_is_a_protocol_error() {
        assert!(decode_mcp_text("exec", "not json at all").is_err());
    }

    #[test]
    fn connection_splits_cleanly() {
        let (connection, rest) = split_connection(&serde_json::json!({
            "connection": "box",
            "command": "uptime",
        }));
        assert_eq!(connection.as_deref(), Some("box"));
        assert!(rest.get("connection").is_none());
        assert_eq!(
            rest.get("command").and_then(|v| v.as_str()),
            Some("uptime")
        );
    }
}
