//! Remote tool configuration: how the ssh-wrapper CLI is reached.
//!
//! Credentials never enter this config: the ssh-wrapper binary owns its own
//! connection secrets. This struct only names the binary, the default
//! connection and the call budgets.

use serde::{Deserialize, Serialize};

use super::mcp::RemoteToolMcpConfig;
use crate::component::ComponentRequest;
use std::path::{Path, PathBuf};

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
    /// ssh-wrapper executable. An absolute path pins the binary; a bare name
    /// is only a fallback when the component store cannot answer.
    pub binary: String,
    /// Component store id providing the binary. Empty disables the store.
    pub component: String,
    /// Version pinned by configuration; absent follows the store pointer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component_version: Option<String>,
    /// Refuse the bare-name fallback: the binary must come from the store or
    /// an absolute configured path.
    pub require_component: bool,
    /// Fetch the release at startup when the component is not installed yet.
    pub auto_install: bool,
    /// Default connection name used when a call names none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_connection: Option<String>,
    /// Allowlist for model-selected connections. `None` means only the
    /// default connection is usable; an empty list is normalized to `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_connections: Option<Vec<String>>,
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
    /// Remote root every proxied path resolves under. Required when proxy
    /// mode is enabled; absence fails closed instead of passing paths
    /// through untouched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_remote_root: Option<String>,
    /// Local tool ids excluded from proxying. Listed tools keep their
    /// local executors even when proxy mode is enabled.
    #[serde(default)]
    pub proxy_except: Vec<String>,
    /// Catalogue refresh interval in seconds. `None` disables background
    /// refresh and keeps the startup snapshot for the process lifetime.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_interval_secs: Option<u64>,
    /// Optional MCP backend. Absent keeps the CLI subprocess path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<RemoteToolMcpConfig>,
}

impl Default for RemoteToolConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            binary: "ssh-wrapper".to_string(),
            component: crate::component::SSH_WRAPPER_COMPONENT.to_string(),
            component_version: None,
            require_component: false,
            auto_install: false,
            default_connection: None,
            allowed_connections: None,
            timeout_ms: DEFAULT_REMOTE_TOOL_TIMEOUT_MS,
            config_path: None,
            max_output_bytes: DEFAULT_REMOTE_TOOL_MAX_OUTPUT_BYTES,
            no_cache: false,
            proxy_enabled: false,
            proxy_remote_root: None,
            proxy_except: Vec::new(),
            refresh_interval_secs: None,
            mcp: None,
        }
    }
}

impl RemoteToolConfig {
    /// Fail-closed validation shared by every config source.
    pub fn validate(&self) -> Result<(), String> {
        if self.binary.trim().is_empty() {
            return Err("remote-tool binary must not be blank".to_string());
        }
        let component = self.component.trim();
        if component.is_empty() {
            if self.require_component {
                return Err(
                    "remote-tool requireComponent needs a component id to resolve".to_string(),
                );
            }
            if self.component_version.is_some() || self.auto_install {
                return Err(
                    "remote-tool componentVersion and autoInstall need a component id".to_string(),
                );
            }
        } else {
            crate::component::validate_id(component).map_err(|error| error.to_string())?;
        }
        if let Some(version) = self.component_version.as_deref() {
            let trimmed = version.trim();
            if trimmed.is_empty() {
                return Err("remote-tool componentVersion must not be blank".to_string());
            }
            crate::component::validate_version(trimmed).map_err(|error| error.to_string())?;
        }
        if self.auto_install {
            let pinned = self
                .component_version
                .as_deref()
                .is_some_and(|version| !version.trim().is_empty());
            if !pinned {
                return Err(
                    "remote-tool autoInstall needs componentVersion: the release to fetch must be \
                     explicit"
                        .to_string(),
                );
            }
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
        if self.proxy_enabled && self.proxy_remote_root.is_none() {
            return Err(
                "remote-tool proxy requires proxyRemoteRoot; refusing passthrough".to_string(),
            );
        }
        if let Some(allowlist) = self.allowed_connections.as_deref() {
            if allowlist.iter().any(|name| name.trim().is_empty()) {
                return Err("remote-tool allowedConnections must not contain blanks".to_string());
            }
        }
        if self.proxy_except.iter().any(|name| name.trim().is_empty()) {
            return Err("remote-tool proxyExcept must not contain blanks".to_string());
        }
        if self.refresh_interval_secs.is_some_and(|secs| secs < 1) {
            return Err("remote-tool refreshIntervalSecs must be at least 1".to_string());
        }
        if let Some(mcp) = self.mcp.as_ref() {
            mcp.validate()?;
        }
        Ok(())
    }

    /// Component request describing this configuration: which store entry to
    /// resolve, which version is pinned, and whether the bare-name fallback
    /// is allowed.
    pub fn component_request(&self) -> ComponentRequest {
        let binary = self.binary.trim();
        let path_override = Path::new(binary)
            .is_absolute()
            .then(|| PathBuf::from(binary));
        ComponentRequest {
            id: self.component.trim().to_string(),
            version: self
                .component_version
                .as_deref()
                .map(str::trim)
                .filter(|version| !version.is_empty())
                .map(str::to_string),
            path_override,
            fallback_binary: binary.to_string(),
            require_store: self.require_component,
            auto_install: self.auto_install,
            verify: crate::component::verify_from_env(),
        }
    }

    /// Whether `tool_id` stays local even when proxy mode is enabled.
    pub fn proxy_excluded(&self, tool_id: &str) -> bool {
        self.proxy_except
            .iter()
            .any(|excluded| excluded.trim() == tool_id)
    }

    /// Effective connection allowlist: explicit entries plus the default.
    /// `None` means the caller must use the default connection.
    pub fn connection_allowlist(&self) -> Option<Vec<String>> {
        let mut names: Vec<String> = self
            .allowed_connections
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .collect();
        if let Some(default) = self.default_connection.as_deref().map(str::trim) {
            if !default.is_empty() && !names.iter().any(|name| name == default) {
                names.push(default.to_string());
            }
        }
        names.sort();
        names.dedup();
        if names.is_empty() {
            None
        } else {
            Some(names)
        }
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

    #[test]
    fn proxy_requires_a_remote_root() {
        let config = RemoteToolConfig {
            enabled: true,
            proxy_enabled: true,
            ..RemoteToolConfig::default()
        };
        assert!(config.validate().is_err());
        let config = RemoteToolConfig {
            enabled: true,
            proxy_enabled: true,
            proxy_remote_root: Some("/srv/app".to_string()),
            ..RemoteToolConfig::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn allowlist_merges_the_default_connection() {
        let config = RemoteToolConfig {
            default_connection: Some("box".to_string()),
            allowed_connections: Some(vec!["lab".to_string()]),
            ..RemoteToolConfig::default()
        };
        assert_eq!(
            config.connection_allowlist(),
            Some(vec!["box".to_string(), "lab".to_string()])
        );
        assert!(!config.proxy_excluded("read_file"));
        let config = RemoteToolConfig {
            proxy_except: vec!["execute_in_session".to_string()],
            ..RemoteToolConfig::default()
        };
        assert!(config.proxy_excluded("execute_in_session"));
    }
}
