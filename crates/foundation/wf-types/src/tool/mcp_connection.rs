use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum McpServerStatus {
    Connecting,
    Connected,
    Disconnected,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum McpTransportType {
    Stdio,
    StreamableHttp,
}

/// Connection lifecycle mode: lazy/eager/keep-alive.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum McpServerLifecycle {
    #[default]
    Lazy,
    Eager,
    KeepAlive,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpServerConfig {
    Stdio(McpStdioConfig),
    #[serde(rename = "streamable-http")]
    StreamableHttp(McpStreamableHttpConfig),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfigBase {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    /// Per-call timeout in seconds (schema default: 60).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    /// Retained for parsing historical configs only. Per-tool approval is
    /// owned by approval settings; the connection layer only enforces
    /// `disabled` and `disabled_tools`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub always_allow: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled_tools: Option<Vec<String>>,
    /// Connection lifecycle mode; absent means manager default (lazy).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<McpServerLifecycle>,
    /// Idle disconnect timeout in seconds (0 = never).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_timeout: Option<u64>,
    /// Health check interval in seconds (keep-alive servers only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health_check_interval: Option<u64>,
    /// Operator-pinned fingerprint of the tool catalog. When set, the
    /// first discovery of a session must match it or the server is
    /// frozen. Absent means the session pins whatever it first sees.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_catalog_fingerprint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpStdioConfig {
    #[serde(flatten)]
    pub base: McpServerConfigBase,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<crate::Metadata>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct McpStreamableHttpConfig {
    #[serde(flatten)]
    pub base: McpServerConfigBase,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<crate::Metadata>,
    /// Route-only proxy address; embeds no credentials. Absent keeps the
    /// environment proxy behavior. The password lives in the credential
    /// store under the route-derived key and is composed transiently.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    /// Hosts bypassing `proxy`, same spelling as the standard `NO_PROXY`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_proxy: Option<Vec<String>>,
}

impl std::fmt::Debug for McpStreamableHttpConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `Serialize` stays intact for config round-trips, but `Debug` must
        // not leak a bearer token when a server descriptor lands in a log.
        // Only the header values are secret; every other field is safe to
        // print verbatim.
        let mut out = f.debug_struct("McpStreamableHttpConfig");
        out.field("base", &self.base)
            .field("url", &self.url)
            .field("headers", &redacted_headers(self.headers.as_ref()))
            .field("proxy", &self.proxy)
            .field("no_proxy", &self.no_proxy);
        out.finish()
    }
}

/// Header map with secret values replaced, in the same shape as the original.
fn redacted_headers(headers: Option<&crate::Metadata>) -> Option<crate::Metadata> {
    headers.map(|headers| {
        headers
            .iter()
            .map(|(name, value)| {
                let lower = name.to_ascii_lowercase();
                let secret = lower == "authorization"
                    || lower.contains("token")
                    || lower.contains("key")
                    || lower == "cookie"
                    || lower == "set-cookie";
                let value = if secret {
                    serde_json::Value::String("<redacted>".to_string())
                } else {
                    value.clone()
                };
                (name.clone(), value)
            })
            .collect()
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpResource {
    pub uri: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpResourceTemplate {
    pub uri_template: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpResourceContent {
    pub uri: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
    /// Original payload for resource variants this build does not model.
    /// Preserved instead of dropped so newer protocol shapes stay visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpResourceReadResult {
    pub contents: Vec<McpResourceContent>,
}

/// Top-level MCP settings object, matching the `mcp-settings.json` format.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct McpSettings {
    #[serde(rename = "mcpServers", alias = "mcp_servers", default)]
    pub mcp_servers: HashMap<String, McpServerConfig>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_secret_headers_but_keeps_serialize_intact() {
        let mut headers = crate::Metadata::new();
        headers.insert(
            "Authorization".to_string(),
            serde_json::Value::String("Bearer sk-secret".to_string()),
        );
        headers.insert(
            "X-Api-Key".to_string(),
            serde_json::Value::String("secret-key".to_string()),
        );
        headers.insert(
            "Content-Type".to_string(),
            serde_json::Value::String("application/json".to_string()),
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
            url: "http://localhost:9000/mcp".to_string(),
            headers: Some(headers),
            proxy: None,
            no_proxy: None,
        };
        let debug = format!("{config:?}");
        assert!(!debug.contains("sk-secret"), "{debug}");
        assert!(!debug.contains("secret-key"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
        assert!(debug.contains("application/json"), "{debug}");
        // Serialization remains complete for config persistence.
        let wire = serde_json::to_string(&config).expect("serialize");
        assert!(wire.contains("Bearer sk-secret"), "{wire}");
    }
}
