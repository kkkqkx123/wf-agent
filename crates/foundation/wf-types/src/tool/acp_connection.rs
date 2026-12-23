//! ACP (Agent Client Protocol) external-agent configuration contracts.
//!
//! These types mirror the MCP connection configuration shapes: settings are
//! keyed by agent id, each entry carries a transport (stdio subprocess or
//! remote endpoint) plus lifecycle fields shared by both. Capability
//! snapshots describe what a connected agent declared during negotiation;
//! consumers degrade honestly on absent entries instead of assuming support.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum AcpServerStatus {
    Connecting,
    Connected,
    Disconnected,
}

/// Connection lifecycle mode: lazy/eager/keep-alive.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AcpServerLifecycle {
    #[default]
    Lazy,
    Eager,
    KeepAlive,
}

/// Declared expectation about where the external agent performs side
/// effects. `ClientMediated` means the agent routes file and terminal
/// operations through ACP reverse requests (fs/*, terminal/*); `Unknown`
/// is the fail-safe default and tightens permission handling.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AcpSideEffectTrust {
    ClientMediated,
    #[default]
    Unknown,
}

/// Protocol version negotiation strategy for a connection.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AcpProtocolNegotiation {
    #[default]
    V1,
    V2First,
}

/// A session config option value in settings files: boolean options carry
/// `bool`, select options carry the value id string.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum AcpConfigValue {
    Bool(bool),
    Id(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AcpServerConfigBase {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    /// Connection lifecycle mode; absent means manager default (lazy).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<AcpServerLifecycle>,
    /// Connect/initialize timeout in seconds; absent uses the manager default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connect_timeout_secs: Option<u64>,
    /// Idle disconnect timeout in seconds (0 = never).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_timeout_secs: Option<u64>,
    /// Side-effect trust declaration; absent means unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trust: Option<AcpSideEffectTrust>,
    /// Protocol negotiation strategy; absent means stable v1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol_negotiation: Option<AcpProtocolNegotiation>,
    /// Mode new sessions start in, for agents that support modes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_mode: Option<String>,
    /// Default session config option values, keyed by option id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_config_options: Option<HashMap<String, AcpConfigValue>>,
    /// Favorited session config option values, keyed by option id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favorite_config_option_values: Option<HashMap<String, AcpConfigValue>>,
}

impl AcpServerConfigBase {
    pub fn lifecycle_or_default(&self) -> AcpServerLifecycle {
        self.lifecycle.unwrap_or_default()
    }

    pub fn trust_or_default(&self) -> AcpSideEffectTrust {
        self.trust.unwrap_or_default()
    }

    pub fn negotiation_or_default(&self) -> AcpProtocolNegotiation {
        self.protocol_negotiation.unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AcpStdioConfig {
    #[serde(flatten)]
    pub base: AcpServerConfigBase,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<HashMap<String, String>>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct AcpRemoteConfig {
    #[serde(flatten)]
    pub base: AcpServerConfigBase,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<crate::Metadata>,
}

impl std::fmt::Debug for AcpRemoteConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Serialize stays intact for config round-trips, but Debug must not
        // leak a bearer token when a server descriptor lands in a log.
        let mut out = f.debug_struct("AcpRemoteConfig");
        out.field("base", &self.base)
            .field("url", &self.url)
            .field("headers", &redacted_headers(self.headers.as_ref()));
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
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AcpAgentConfig {
    Stdio(AcpStdioConfig),
    Remote(AcpRemoteConfig),
}

impl AcpAgentConfig {
    pub fn base(&self) -> &AcpServerConfigBase {
        match self {
            Self::Stdio(c) => &c.base,
            Self::Remote(c) => &c.base,
        }
    }

    pub fn is_disabled(&self) -> bool {
        self.base().disabled.unwrap_or(false)
    }
}

/// Top-level ACP settings object: `{"agents": { "<id>": { ... } }}`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct AcpSettings {
    #[serde(rename = "agents", alias = "agent_servers", default)]
    pub agents: HashMap<String, AcpAgentConfig>,
}

/// One prompt content block accepted by the prompt driver. The mapping to
/// wire blocks happens in wf-acp; capability gates reject blocks the agent
/// did not advertise support for instead of degrading them silently.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AcpContentBlock {
    Text {
        text: String,
    },
    Image {
        data: String,
        mime_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uri: Option<String>,
    },
    Audio {
        data: String,
        mime_type: String,
    },
    ResourceLink {
        uri: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime_type: Option<String>,
    },
    ResourceText {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uri: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime_type: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AcpAuthMethodInfo {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Terminal auth methods expect the user to run the given command in a
    /// terminal; agent auth methods are driven by the client directly.
    pub terminal: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct AcpPromptCapabilitiesInfo {
    #[serde(default)]
    pub image: bool,
    #[serde(default)]
    pub audio: bool,
    #[serde(default)]
    pub embedded_context: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AcpSessionModeInfo {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AcpConfigSelectOptionInfo {
    pub value: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AcpConfigOptionKindInfo {
    Select {
        current_value: String,
        options: Vec<AcpConfigSelectOptionInfo>,
    },
    Boolean {
        current_value: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AcpConfigOptionInfo {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Option category as reported by the agent (model, mode, speed,
    /// thought_level, ...). Free-form on purpose: unknown categories stay
    /// visible instead of being dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub kind: AcpConfigOptionKindInfo,
}

/// Capability snapshot produced by one successful initialize negotiation.
/// It is valid only while its connection lives; consumers must treat a
/// missing snapshot as "unknown", never as "supported".
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AcpCapabilitySnapshot {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
    /// Negotiated protocol version number when the agent reported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<u32>,
    pub supports_load_session: bool,
    pub prompt: AcpPromptCapabilitiesInfo,
    pub mcp_http: bool,
    pub mcp_sse: bool,
    pub mcp_acp: bool,
    pub session_system_prompt_append: bool,
    pub session_system_prompt_override: bool,
    pub session_options: bool,
    pub session_title: bool,
    pub session_resume: bool,
    pub session_fork: bool,
    #[serde(default)]
    pub auth_methods: Vec<AcpAuthMethodInfo>,
    pub trust: AcpSideEffectTrust,
    pub protocol_negotiation: AcpProtocolNegotiation,
}

/// Normalized token usage for one prompt turn. Fields are present only
/// when the agent reported them; unknown stays unknown, never zero-filled.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct AcpUsageInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    /// Context-window occupancy as reported by usage_update (used/size).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_size: Option<u64>,
}

/// One folded external tool call from a prompt turn.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AcpToolCallInfo {
    pub tool_call_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Terminal status word: pending, in_progress, completed, failed.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_output: Option<serde_json::Value>,
    /// Human-readable summary folded from content blocks and raw output.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub result_text: String,
}

/// MCP server declaration attached to a new ACP session. Mirrors the
/// configured MCP servers so an external agent can call the same tools.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AcpMcpServerDecl {
    Stdio {
        name: String,
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        args: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env: Option<HashMap<String, String>>,
    },
    Http {
        name: String,
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        headers: Option<crate::Metadata>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_covers_both_transports() {
        let settings: AcpSettings = serde_json::from_value(serde_json::json!({
            "agents": {
                "local": {
                    "type": "stdio",
                    "command": "my-agent",
                    "args": ["--acp"],
                    "trust": "client_mediated",
                    "lifecycle": "keep-alive"
                },
                "remote": {
                    "type": "remote",
                    "url": "http://127.0.0.1:9000",
                    "connectTimeoutSecs": 10
                }
            }
        }))
        .expect("settings parse");
        assert_eq!(settings.agents.len(), 2);
        let local = &settings.agents["local"];
        assert!(!local.is_disabled());
        assert_eq!(
            local.base().trust_or_default(),
            AcpSideEffectTrust::ClientMediated
        );
        assert_eq!(
            local.base().lifecycle_or_default(),
            AcpServerLifecycle::KeepAlive
        );
        let wire = serde_json::to_value(&settings).expect("settings serialize");
        assert_eq!(wire["agents"]["local"]["type"], "stdio");
    }

    #[test]
    fn debug_redacts_secret_remote_headers() {
        let mut headers = crate::Metadata::new();
        headers.insert(
            "Authorization".to_string(),
            serde_json::Value::String("Bearer sk-secret".to_string()),
        );
        headers.insert(
            "X-Trace".to_string(),
            serde_json::Value::String("visible".to_string()),
        );
        let config = AcpRemoteConfig {
            base: AcpServerConfigBase {
                disabled: None,
                lifecycle: None,
                connect_timeout_secs: None,
                idle_timeout_secs: None,
                trust: None,
                protocol_negotiation: None,
                default_mode: None,
                default_config_options: None,
                favorite_config_option_values: None,
            },
            url: "http://127.0.0.1:9000".to_string(),
            headers: Some(headers),
        };
        let rendered = format!("{config:?}");
        assert!(!rendered.contains("sk-secret"), "{rendered}");
        assert!(rendered.contains("<redacted>"), "{rendered}");
        assert!(rendered.contains("visible"), "{rendered}");
    }
}
