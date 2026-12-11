//! Observable readiness of the computer-use backend.
//!
//! A `required = false` section degrades to "no computer tools" with a log
//! line, but a log line cannot answer the operator's question later: why does
//! this deployment have no desktop tools? The state is shared with the API
//! context so the diagnostics surface can report the same decision the
//! bootstrap made, without a second probe of the driver.

use std::sync::Arc;

use serde::Serialize;
use tokio::sync::RwLock;

/// Why the backend is not serving tools, in the bootstrap's own vocabulary.
///
/// The class names match [`crate::ComputerError`] variants so the API view and
/// the startup log speak the same language; no new taxonomy is introduced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerReadiness {
    /// Whether a `[computer]` section was configured at all.
    pub enabled: bool,
    /// Whether its tools are registered and callable.
    pub ready: bool,
    /// Transport in use, or `none` when the section is absent.
    pub backend: &'static str,
    /// Whether an enabled but unavailable backend fails startup. Read from
    /// the configured section so diagnostics can tell a hard dependency from
    /// a degraded optional integration.
    #[serde(default)]
    pub required: bool,
    /// Number of tools actually registered.
    pub registered: usize,
    /// The failure class plus detail, present exactly when `ready` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Sessions currently held by the driver adapter. Best effort only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessions_active: Option<usize>,
    /// Outcome of the most recent best-effort release, for debugging leaks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_release: Option<String>,
    /// Assembled tool surface: direct schema entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct: Option<usize>,
    /// Assembled tool surface: discoverable metadata entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discoverable: Option<usize>,
    /// Assembled tool surface: excluded entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excluded: Option<usize>,
    /// Estimated tokens per turn for the assembled surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub est_tokens: Option<u64>,
}

impl ComputerReadiness {
    /// No section configured: an intentional absence, not a failure.
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ready: false,
            backend: "none",
            required: false,
            registered: 0,
            reason: None,
            sessions_active: None,
            last_release: None,
            direct: None,
            discoverable: None,
            excluded: None,
            est_tokens: None,
        }
    }

    /// The backend came up and registered `registered` tools.
    pub fn ready(backend: &'static str, registered: usize) -> Self {
        Self {
            enabled: true,
            ready: true,
            backend,
            required: false,
            registered,
            reason: None,
            sessions_active: None,
            last_release: None,
            direct: None,
            discoverable: None,
            excluded: None,
            est_tokens: None,
        }
    }

    /// The section was configured but could not serve tools.
    pub fn failed(backend: &'static str, reason: impl Into<String>) -> Self {
        Self {
            enabled: true,
            ready: false,
            backend,
            required: false,
            registered: 0,
            reason: Some(reason.into()),
            sessions_active: None,
            last_release: None,
            direct: None,
            discoverable: None,
            excluded: None,
            est_tokens: None,
        }
    }

    /// Record whether this backend is a hard dependency. Written once by the
    /// bootstrap from the configured section, so diagnostics can present a
    /// blocking failure differently from a degraded optional one.
    pub fn with_required(mut self, required: bool) -> Self {
        self.required = required;
        self
    }

    /// Best-effort session observability for leak debugging.
    pub fn with_sessions(mut self, active: usize, last_release: Option<String>) -> Self {
        self.sessions_active = Some(active);
        self.last_release = last_release;
        self
    }

    /// Assembled cost surface for the current tool catalogue.
    pub fn with_cost(
        mut self,
        direct: usize,
        discoverable: usize,
        excluded: usize,
        est_tokens: u64,
    ) -> Self {
        self.direct = Some(direct);
        self.discoverable = Some(discoverable);
        self.excluded = Some(excluded);
        self.est_tokens = Some(est_tokens);
        self
    }

    /// A stable class name for a failure, so the state reads like the log.
    pub fn class_of(error: &crate::ComputerError) -> &'static str {
        match error {
            crate::ComputerError::BinaryMissing { .. } => "BinaryMissing",
            crate::ComputerError::ComponentUnavailable { .. } => "ComponentUnavailable",
            crate::ComputerError::TokenUnreadable { .. } => "TokenUnreadable",
            crate::ComputerError::HandshakeFailed { .. } => "HandshakeFailed",
            crate::ComputerError::CatalogEmpty { .. } => "CatalogEmpty",
            crate::ComputerError::Config(_) => "Config",
        }
    }
}

/// Handle shared between the runtime bootstrap (writer) and the API context
/// (reader). Initialized as `disabled` so an absent section still reports a
/// well-formed state.
pub type SharedComputerReadiness = Arc<RwLock<ComputerReadiness>>;

/// A fresh handle in the `disabled` state.
pub fn new_readiness() -> SharedComputerReadiness {
    Arc::new(RwLock::new(ComputerReadiness::disabled()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_absent_section_has_no_reason() {
        let state = ComputerReadiness::disabled();
        assert!(!state.enabled);
        assert!(!state.ready);
        assert!(state.reason.is_none());
    }

    #[test]
    fn a_failure_names_its_class() {
        let error = crate::ComputerError::CatalogEmpty {
            server: "computer".to_string(),
        };
        let state = ComputerReadiness::failed("desktop", "CatalogEmpty: no tools");
        assert!(!state.ready);
        assert_eq!(state.reason.as_deref(), Some("CatalogEmpty: no tools"));
        assert_eq!(ComputerReadiness::class_of(&error), "CatalogEmpty");
    }

    #[test]
    fn a_ready_state_has_no_reason() {
        let state = ComputerReadiness::ready("container", 42);
        assert!(state.ready);
        assert_eq!(state.registered, 42);
        assert!(state.reason.is_none());
    }

    #[test]
    fn cost_and_session_fields_are_optional_and_round_trip() {
        let state = ComputerReadiness::ready("container", 42)
            .with_sessions(1, Some("ok".to_string()))
            .with_cost(9, 19, 38, 10_000);
        assert_eq!(state.sessions_active, Some(1));
        assert_eq!(state.last_release.as_deref(), Some("ok"));
        assert_eq!(state.direct, Some(9));
        assert_eq!(state.est_tokens, Some(10_000));
        let value = serde_json::to_value(&state).expect("serialize");
        assert_eq!(value["sessionsActive"], 1);
        assert_eq!(value["estTokens"], 10_000);
        let plain = ComputerReadiness::ready("container", 42);
        let value = serde_json::to_value(&plain).expect("serialize");
        assert!(value.get("sessionsActive").is_none());
        assert!(value.get("estTokens").is_none());
    }
}
