//! Remote tool configuration: how the ssh-wrapper CLI is reached.
//!
//! Credentials never enter this config: the ssh-wrapper binary owns its own
//! connection secrets. This struct only names the binary, the default
//! connection and the call budgets.

use serde::{Deserialize, Serialize};

/// Default per-call timeout (milliseconds) when neither the caller nor the
/// config supplies one. Matches the surrounding external-service default.
pub const DEFAULT_REMOTE_TOOL_TIMEOUT_MS: u64 = 30_000;
/// Default retained output budget (bytes) forwarded to the remote backend.
pub const DEFAULT_REMOTE_TOOL_MAX_OUTPUT_BYTES: u64 = 1_048_576;
/// Outer watchdog slack (milliseconds) added on top of the inner timeout so
/// the backend always times out first and reports a structured timeout.
pub const REMOTE_TOOL_TIMEOUT_SLACK_MS: u64 = 5_000;

/// Validated remote-tool client config. Lives in `tools.toml` under
/// `[remote_tool]`, next to the retrieval service section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteToolConfig {
    /// Master switch. No subprocess is spawned while false.
    pub enabled: bool,
    /// ssh-wrapper executable path; a bare name resolves through PATH.
    pub binary: String,
    /// Default connection name used when a call names none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_connection: Option<String>,
    /// Per-call overall timeout in milliseconds (inner backend timeout).
    pub timeout_ms: u64,
    /// Config file forwarded to ssh-wrapper through `--config`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,
    /// Retained output budget in bytes forwarded through
    /// `--max-output-bytes`.
    pub max_output_bytes: u64,
    /// Force `--no-cache` (skip the ssh-wrapper daemon) for debugging.
    pub no_cache: bool,
    /// Proxy mode: same-name local tools delegate to the remote backend.
    pub proxy_enabled: bool,
    /// Remote root every proxied path resolves under. Absent means paths
    /// pass through untouched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_remote_root: Option<String>,
}

impl Default for RemoteToolConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            binary: "ssh-wrapper".to_string(),
            default_connection: None,
            timeout_ms: DEFAULT_REMOTE_TOOL_TIMEOUT_MS,
            config_path: None,
            max_output_bytes: DEFAULT_REMOTE_TOOL_MAX_OUTPUT_BYTES,
            no_cache: false,
            proxy_enabled: false,
            proxy_remote_root: None,
        }
    }
}

impl RemoteToolConfig {
    /// Fail-closed validation shared by every config source.
    pub fn validate(&self) -> Result<(), String> {
        if self.binary.trim().is_empty() {
            return Err("remote-tool binary must not be blank".to_string());
        }
        if self.timeout_ms < 1 {
            return Err("remote-tool timeoutMs must be at least 1".to_string());
        }
        if self.max_output_bytes < 1 {
            return Err("remote-tool maxOutputBytes must be at least 1".to_string());
        }
        if self
            .proxy_remote_root
            .as_deref()
            .is_some_and(|root| root.trim().is_empty())
        {
            return Err("remote-tool proxyRemoteRoot must not be blank".to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_stay_disabled_with_sane_budgets() {
        let config = RemoteToolConfig::default();
        assert!(!config.enabled);
        assert!(!config.proxy_enabled);
        assert_eq!(config.binary, "ssh-wrapper");
        assert_eq!(config.timeout_ms, DEFAULT_REMOTE_TOOL_TIMEOUT_MS);
        assert_eq!(
            config.max_output_bytes,
            DEFAULT_REMOTE_TOOL_MAX_OUTPUT_BYTES
        );
        assert!(config.validate().is_ok());
    }

    #[test]
    fn validation_rejects_blank_binary_and_zero_budgets() {
        let config = RemoteToolConfig {
            binary: "   ".to_string(),
            ..RemoteToolConfig::default()
        };
        assert!(config.validate().is_err());
        let config = RemoteToolConfig {
            timeout_ms: 0,
            ..RemoteToolConfig::default()
        };
        assert!(config.validate().is_err());
        let config = RemoteToolConfig {
            max_output_bytes: 0,
            ..RemoteToolConfig::default()
        };
        assert!(config.validate().is_err());
    }
}
