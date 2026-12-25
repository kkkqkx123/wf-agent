//! MCP server registry: configured servers, their lifecycle mode and
//! runtime status/tools discovered by the connection manager.

use dashmap::DashMap;
use std::time::Duration;

use crate::mcp::rmcp_client::McpToolInfo;
use wf_types::tool::mcp_connection::{McpServerConfig, McpServerLifecycle, McpServerStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpLifecycleMode {
    #[default]
    Lazy,
    Eager,
    KeepAlive,
}

impl McpLifecycleMode {
    pub fn from_server_lifecycle(lifecycle: Option<McpServerLifecycle>) -> Self {
        match lifecycle {
            Some(McpServerLifecycle::Eager) => McpLifecycleMode::Eager,
            Some(McpServerLifecycle::KeepAlive) => McpLifecycleMode::KeepAlive,
            _ => McpLifecycleMode::Lazy,
        }
    }
}

/// Default per-call timeout in milliseconds when a server has no configured
/// timeout (schema default is 60 seconds).
pub const DEFAULT_MCP_TIMEOUT_MS: u64 = 60_000;

/// Resolve the configured timeout to milliseconds. The configuration value
/// is in seconds, matching the `mcp-settings.json` format.
pub fn server_timeout_ms(config: &McpServerConfig) -> u64 {
    let base = match config {
        McpServerConfig::Stdio(c) => &c.base,
        McpServerConfig::StreamableHttp(c) => &c.base,
    };
    base.timeout.unwrap_or(60).saturating_mul(1000).max(1)
}

#[derive(Debug, Clone)]
pub struct McpServerEntry {
    pub name: String,
    pub config: McpServerConfig,
    pub status: McpServerStatus,
    pub tools: Vec<McpToolInfo>,
    pub resources: Vec<wf_types::tool::McpResource>,
    pub resource_templates: Vec<wf_types::tool::McpResourceTemplate>,
    pub lifecycle: McpLifecycleMode,
    /// Idle disconnect timeout; `None` = never disconnect while idle.
    pub idle_timeout: Option<Duration>,
    /// Health check interval for keep-alive servers.
    pub health_check_interval: Option<Duration>,
    /// Fingerprint of the tool catalog pinned for the current session.
    /// `None` until the first successful discovery of the session.
    pub catalog_fingerprint: Option<String>,
    /// Set when a later discovery deviated from the pinned fingerprint
    /// (or from the operator-expected fingerprint): the catalog is frozen
    /// and tool calls are refused until reconnect.
    pub catalog_drifted: bool,
}

impl McpServerEntry {
    pub(super) fn new(name: String, config: McpServerConfig) -> Self {
        let lifecycle =
            McpLifecycleMode::from_server_lifecycle(base_config(&config).and_then(|b| b.lifecycle));
        let idle_timeout = base_config(&config)
            .and_then(|b| b.idle_timeout)
            .map(Duration::from_secs);
        let health_check_interval = base_config(&config)
            .and_then(|b| b.health_check_interval)
            .map(Duration::from_secs);
        Self {
            name,
            config,
            status: McpServerStatus::Disconnected,
            tools: Vec::new(),
            resources: Vec::new(),
            resource_templates: Vec::new(),
            lifecycle,
            idle_timeout,
            health_check_interval,
            catalog_fingerprint: None,
            catalog_drifted: false,
        }
    }
}

pub(super) fn base_config(
    config: &McpServerConfig,
) -> Option<&wf_types::tool::mcp_connection::McpServerConfigBase> {
    match config {
        McpServerConfig::Stdio(c) => Some(&c.base),
        McpServerConfig::StreamableHttp(c) => Some(&c.base),
    }
}

pub struct McpServerRegistry {
    pub(super) servers: DashMap<String, McpServerEntry>,
}

impl McpServerRegistry {
    pub fn new() -> Self {
        Self {
            servers: DashMap::new(),
        }
    }

    pub fn register(&self, name: impl Into<String>, config: McpServerConfig) {
        let name = name.into();
        self.servers
            .insert(name.clone(), McpServerEntry::new(name, config));
    }

    pub fn unregister(&self, name: &str) -> Option<McpServerEntry> {
        self.servers.remove(name).map(|(_, v)| v)
    }

    pub fn get(&self, name: &str) -> Option<McpServerEntry> {
        self.servers.get(name).map(|e| e.clone())
    }

    pub fn list(&self) -> Vec<McpServerEntry> {
        self.servers.iter().map(|e| e.value().clone()).collect()
    }

    pub fn update_status(&self, name: &str, status: McpServerStatus) {
        if let Some(mut entry) = self.servers.get_mut(name) {
            entry.status = status;
        }
    }

    pub fn update_tools(&self, name: &str, tools: Vec<McpToolInfo>) {
        if let Some(mut entry) = self.servers.get_mut(name) {
            entry.tools = tools;
        }
    }

    /// Clear the session catalog pin and drift state (on connect and on
    /// disconnect: a fresh session is a fresh trust decision).
    pub fn reset_catalog_pin(&self, name: &str) {
        if let Some(mut entry) = self.servers.get_mut(name) {
            entry.catalog_fingerprint = None;
            entry.catalog_drifted = false;
        }
    }

    /// Whether the server's catalog drifted from its pin in this session.
    pub fn is_catalog_drifted(&self, name: &str) -> bool {
        self.servers.get(name).is_some_and(|e| e.catalog_drifted)
    }

    /// Apply one freshly discovered catalog under the session pin.
    /// The first discovery of a session establishes the baseline (checked
    /// against `expected` when the operator pinned one); later
    /// discoveries must reproduce it exactly or the server freezes with
    /// its previous catalog intact. A catalog containing duplicate tool
    /// names is rejected whole. Returns the outcome for the caller to
    /// surface.
    pub fn apply_tool_catalog(
        &self,
        name: &str,
        tools: Vec<McpToolInfo>,
        expected: Option<&str>,
    ) -> CatalogApply {
        let Some(mut entry) = self.servers.get_mut(name) else {
            return CatalogApply::UnknownServer;
        };
        let mut seen = std::collections::HashSet::new();
        for tool in &tools {
            if !seen.insert(tool.name.as_str()) {
                return CatalogApply::DuplicateToolName(tool.name.clone());
            }
        }
        let fingerprint = catalog_fingerprint(&tools);
        if entry.catalog_drifted {
            return CatalogApply::Drifted;
        }
        match entry.catalog_fingerprint.as_deref() {
            None => {
                if let Some(expected) = expected {
                    if expected != fingerprint {
                        entry.catalog_drifted = true;
                        return CatalogApply::Drifted;
                    }
                }
                entry.catalog_fingerprint = Some(fingerprint);
                entry.tools = tools;
                CatalogApply::Accepted
            }
            Some(pinned) if pinned == fingerprint => {
                entry.tools = tools;
                CatalogApply::Accepted
            }
            Some(_) => {
                entry.catalog_drifted = true;
                CatalogApply::Drifted
            }
        }
    }

    pub fn update_resources(&self, name: &str, resources: Vec<wf_types::tool::McpResource>) {
        if let Some(mut entry) = self.servers.get_mut(name) {
            entry.resources = resources;
        }
    }

    pub fn update_resource_templates(
        &self,
        name: &str,
        templates: Vec<wf_types::tool::McpResourceTemplate>,
    ) {
        if let Some(mut entry) = self.servers.get_mut(name) {
            entry.resource_templates = templates;
        }
    }

    pub fn is_disabled(&self, name: &str) -> bool {
        self.servers
            .get(name)
            .map(|e| {
                base_config(&e.config)
                    .map(|b| b.disabled == Some(true))
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    pub fn is_tool_allowed(&self, server_name: &str, tool_name: &str) -> bool {
        let Some(entry) = self.servers.get(server_name) else {
            return false;
        };

        let Some(base) = base_config(&entry.config) else {
            return false;
        };

        if base.disabled == Some(true) {
            return false;
        }

        if let Some(disabled_tools) = &base.disabled_tools {
            if disabled_tools.contains(&tool_name.to_string()) {
                return false;
            }
        }

        true
    }
}

/// Outcome of applying one discovered catalog under the session pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogApply {
    /// Catalog accepted (baseline matched or just established).
    Accepted,
    /// Catalog deviated from the pin: frozen, previous catalog kept.
    Drifted,
    /// Catalog contained a duplicate tool name: rejected whole.
    DuplicateToolName(String),
    /// No such server in the registry.
    UnknownServer,
}

/// Stable fingerprint of one server's tool catalog: tools sort by name,
/// then name, description, canonical schema text and annotation bits are
/// hashed in order, so any server-side change to the declared surface
/// changes the fingerprint.
fn catalog_fingerprint(tools: &[McpToolInfo]) -> String {
    let mut sorted: Vec<&McpToolInfo> = tools.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut hasher = blake3::Hasher::new();
    hasher.update(&(sorted.len() as u64).to_le_bytes());
    for tool in sorted {
        hasher.update(tool.name.as_bytes());
        hasher.update(&[0]);
        hasher.update(tool.description.as_deref().unwrap_or_default().as_bytes());
        hasher.update(&[0]);
        let schema = tool
            .input_schema
            .as_ref()
            .map(|v| v.to_string())
            .unwrap_or_default();
        hasher.update(schema.as_bytes());
        hasher.update(&[0]);
        let a = tool.annotations.as_ref();
        let bits: u8 = [
            a.and_then(|x| x.read_only),
            a.and_then(|x| x.destructive),
            a.and_then(|x| x.idempotent),
            a.and_then(|x| x.open_world),
        ]
        .iter()
        .enumerate()
        .map(|(i, v)| match v {
            Some(true) => 1u8 << i,
            Some(false) => 1u8 << (i + 4),
            None => 0,
        })
        .sum();
        hasher.update(&[bits]);
        hasher.update(&[0]);
    }
    hasher.finalize().to_hex().to_string()
}

impl Default for McpServerRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
