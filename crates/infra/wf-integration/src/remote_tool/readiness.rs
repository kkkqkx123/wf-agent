//! Observable readiness of the remote-tool backend.
//!
//! A failing remote backend degrades to "local tools only" with a log line,
//! but a log line cannot answer the operator's question later: why does this
//! deployment have no remote tools? The state is shared with the API context
//! so the diagnostics surface can report the same decision the bootstrap
//! made, without a second probe of the backend. There is no `required`
//! semantic here: remote tools are an addition, never a boot requirement,
//! so an enabled-but-failed backend is always a degradation, never blocking.

use std::sync::Arc;

use serde::Serialize;
use tokio::sync::RwLock;

/// Why the backend is not serving tools, in the bootstrap's own vocabulary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteToolReadiness {
    /// Whether a `[remote_tool]` section was configured at all.
    pub enabled: bool,
    /// Whether its tools are registered and callable.
    pub ready: bool,
    /// Transport in use, or `none` when the section is absent:
    /// `subprocess`, `mcp-stdio` or `mcp-http`.
    pub transport: String,
    /// Number of tools actually registered.
    pub registered: usize,
    /// The failure class plus detail, present exactly when `ready` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl RemoteToolReadiness {
    /// No section configured: an intentional absence, not a failure.
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ready: false,
            transport: "none".to_string(),
            registered: 0,
            reason: None,
        }
    }

    /// The backend came up and registered `registered` tools.
    pub fn ready(transport: &str, registered: usize) -> Self {
        Self {
            enabled: true,
            ready: true,
            transport: transport.to_string(),
            registered,
            reason: None,
        }
    }

    /// The section was configured but could not serve tools. Startup
    /// continues with local tools only; this record explains why afterwards.
    pub fn failed(transport: &str, reason: impl Into<String>) -> Self {
        Self {
            enabled: true,
            ready: false,
            transport: transport.to_string(),
            registered: 0,
            reason: Some(reason.into()),
        }
    }
}

/// Handle shared between the runtime bootstrap (writer) and the API context
/// (reader). Initialized as `disabled` so an absent section still reports a
/// well-formed state.
pub type SharedRemoteToolReadiness = Arc<RwLock<RemoteToolReadiness>>;

/// A fresh handle in the `disabled` state.
pub fn new_remote_tool_readiness() -> SharedRemoteToolReadiness {
    Arc::new(RwLock::new(RemoteToolReadiness::disabled()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_absent_section_has_no_reason() {
        let state = RemoteToolReadiness::disabled();
        assert!(!state.enabled);
        assert!(!state.ready);
        assert_eq!(state.transport, "none");
        assert!(state.reason.is_none());
    }

    #[test]
    fn a_ready_state_records_the_transport_and_the_surface() {
        let state = RemoteToolReadiness::ready("mcp-http", 7);
        assert!(state.enabled);
        assert!(state.ready);
        assert_eq!(state.registered, 7);
        assert!(state.reason.is_none());
    }

    #[test]
    fn a_failure_names_its_cause_but_is_never_required() {
        let state = RemoteToolReadiness::failed(
            "subprocess",
            "ComponentUnavailable: ssh-wrapper missing from the component store",
        );
        assert!(state.enabled);
        assert!(!state.ready);
        assert_eq!(state.registered, 0);
        assert!(state
            .reason
            .as_deref()
            .expect("reason")
            .starts_with("ComponentUnavailable"));
    }

    #[test]
    fn the_state_round_trips_camel_case() {
        let state = RemoteToolReadiness::failed("mcp-stdio", "connect refused");
        let value = serde_json::to_value(&state).expect("serialize");
        assert_eq!(value["transport"], "mcp-stdio");
        assert_eq!(value["reason"], "connect refused");
        let plain = RemoteToolReadiness::disabled();
        let value = serde_json::to_value(&plain).expect("serialize");
        assert!(value.get("reason").is_none());
    }
}
