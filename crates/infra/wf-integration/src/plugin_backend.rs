//! Plugin-declared external integration backend status.
//!
//! A plugin can declare shared external backends (a managed subprocess or a
//! plain endpoint). The runtime supervisor owns the live records; this module
//! only carries the point-in-time shape so API, CLI and TUI surfaces can read
//! the state without depending on the runtime or the plugin engine. The
//! supervisor replaces the whole snapshot after every activation or teardown,
//! so readers always see a consistent list, never a half-written one.

use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

/// Point-in-time status of one supervised plugin integration backend, shaped
/// for diagnostics surfaces. `running` means the supervised process answered
/// readiness (subprocess) or the endpoint is configured (endpoint); `detail`
/// carries the supervisor's trailing cause when it does not.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginBackendStatus {
    /// Plugin that declared the backend.
    pub plugin_id: String,
    /// Backend registration name (also the default tool prefix source).
    pub backend: String,
    /// Transport shape: `subprocess` or `endpoint`.
    pub transport: String,
    /// Base URL of a managed loopback process, or the declared endpoint URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// True when the host supervises a child process for this backend.
    pub managed: bool,
    /// Whether the backend can serve tools right now.
    pub running: bool,
    /// Supervisor's trailing cause when `running` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Tool prefix the backend's paired tools are exposed under.
    pub tool_prefix: String,
    /// Per-call timeout declared by the backend.
    pub timeout_ms: u64,
    /// Default risk the backend applies to paired tools without their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk_level: Option<String>,
}

/// Shared, wholesale-replaced snapshot of plugin backend statuses.
///
/// The writer (runtime supervisor) swaps the whole vector after each
/// mutation; readers clone the current list. Locks are held only for the
/// clone — never across an await — so both sync supervisors and async API
/// handlers can share one handle.
#[derive(Clone, Default)]
pub struct SharedPluginBackendStatuses(Arc<RwLock<Vec<PluginBackendStatus>>>);

/// Fresh, empty shared snapshot handle.
pub fn new_plugin_backend_statuses() -> SharedPluginBackendStatuses {
    SharedPluginBackendStatuses::default()
}

impl SharedPluginBackendStatuses {
    /// Replace the whole snapshot with `statuses`.
    pub fn replace(&self, statuses: Vec<PluginBackendStatus>) {
        if let Ok(mut guard) = self.0.write() {
            *guard = statuses;
        }
    }

    /// Clone of the current snapshot, ordered by the writer's last replace.
    pub fn read(&self) -> Vec<PluginBackendStatus> {
        match self.0.read() {
            Ok(guard) => guard.clone(),
            // A poisoned lock means a writer panicked mid-replace; report the
            // absence honestly rather than blocking diagnostics forever.
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(backend: &str, running: bool) -> PluginBackendStatus {
        PluginBackendStatus {
            plugin_id: "p1".into(),
            backend: backend.into(),
            transport: "endpoint".into(),
            endpoint: Some("https://tools.example.com".into()),
            managed: false,
            running,
            detail: None,
            tool_prefix: format!("{backend}_"),
            timeout_ms: 5_000,
            risk_level: None,
        }
    }

    #[test]
    fn replace_swaps_the_whole_snapshot() {
        let shared = new_plugin_backend_statuses();
        assert!(shared.read().is_empty());
        shared.replace(vec![status("jira", true)]);
        assert_eq!(shared.read().len(), 1);
        shared.replace(vec![status("confluence", false)]);
        assert_eq!(shared.read().len(), 1);
        assert_eq!(shared.read()[0].backend, "confluence");
    }

    #[test]
    fn status_serializes_camel_case_fields() {
        let value = serde_json::to_value(status("jira", true)).expect("serialize");
        assert_eq!(value["pluginId"], "p1");
        assert_eq!(value["toolPrefix"], "jira_");
        assert_eq!(value["timeoutMs"], 5_000);
        assert!(value.get("riskLevel").is_none());
        let value = serde_json::to_value(status("jira", false)).expect("serialize");
        assert!(value.get("detail").is_none());
    }

    #[test]
    fn read_recovers_from_a_poisoned_lock() {
        let shared = SharedPluginBackendStatuses::default();
        shared.replace(vec![status("jira", true)]);
        let clone = shared.clone();
        let _ = std::thread::spawn(move || {
            let _guard = clone.0.write().expect("write guard");
            panic!("poison the lock");
        })
        .join();
        assert_eq!(shared.read().len(), 1);
    }
}
