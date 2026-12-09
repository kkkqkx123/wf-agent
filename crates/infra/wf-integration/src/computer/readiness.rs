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
    /// Number of tools actually registered.
    pub registered: usize,
    /// The failure class plus detail, present exactly when `ready` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ComputerReadiness {
    /// No section configured: an intentional absence, not a failure.
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ready: false,
            backend: "none",
            registered: 0,
            reason: None,
        }
    }

    /// The backend came up and registered `registered` tools.
    pub fn ready(backend: &'static str, registered: usize) -> Self {
        Self {
            enabled: true,
            ready: true,
            backend,
            registered,
            reason: None,
        }
    }

    /// The section was configured but could not serve tools.
    pub fn failed(backend: &'static str, reason: impl Into<String>) -> Self {
        Self {
            enabled: true,
            ready: false,
            backend,
            registered: 0,
            reason: Some(reason.into()),
        }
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
}
