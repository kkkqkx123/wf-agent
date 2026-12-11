//! Observable readiness of the browser-use backend.
//!
//! A `required = false` section degrades to "no browser tools" with a log
//! line, but a log line cannot answer the operator's later question: why
//! does this deployment have no browser tools? The state is shared with the
//! API context so the diagnostics surface can report the same decision the
//! bootstrap made, without a second probe of the browser.

use std::sync::Arc;

use serde::Serialize;
use tokio::sync::RwLock;

/// Why the backend is not serving tools, in the bootstrap's own vocabulary.
///
/// The class names match [`crate::BrowserError`] variants so the API view and
/// the startup log speak the same language; no new taxonomy is introduced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserReadiness {
    /// Whether a `[browser]` section was configured at all.
    pub enabled: bool,
    /// Whether its tools are registered and callable.
    pub ready: bool,
    /// Number of tools actually registered.
    pub registered: usize,
    /// Whether an enabled but unavailable backend fails startup. Read from
    /// the configured section so diagnostics can tell a hard dependency from
    /// a degraded optional integration.
    #[serde(default)]
    pub required: bool,
    /// The failure class plus detail, present exactly when `ready` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Task spaces currently held by the browser adapter. Best effort only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spaces_active: Option<usize>,
    /// Outcome of the most recent best-effort release, for debugging leaks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_release: Option<String>,
}

impl BrowserReadiness {
    /// No section configured: an intentional absence, not a failure.
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ready: false,
            registered: 0,
            required: false,
            reason: None,
            spaces_active: None,
            last_release: None,
        }
    }

    /// The backend came up and registered `registered` tools.
    pub fn ready(registered: usize) -> Self {
        Self {
            enabled: true,
            ready: true,
            registered,
            required: false,
            reason: None,
            spaces_active: None,
            last_release: None,
        }
    }

    /// The section was configured but could not serve tools.
    pub fn failed(reason: impl Into<String>) -> Self {
        Self {
            enabled: true,
            ready: false,
            registered: 0,
            required: false,
            reason: Some(reason.into()),
            spaces_active: None,
            last_release: None,
        }
    }

    /// Record whether this backend is a hard dependency. Written once by the
    /// bootstrap from the configured section, so diagnostics can present a
    /// blocking failure differently from a degraded optional one.
    pub fn with_required(mut self, required: bool) -> Self {
        self.required = required;
        self
    }

    /// Best-effort space observability for leak debugging.
    pub fn with_spaces(mut self, active: usize, last_release: Option<String>) -> Self {
        self.spaces_active = Some(active);
        self.last_release = last_release;
        self
    }

    /// A stable class name for a failure, so the state reads like the log.
    pub fn class_of(error: &crate::BrowserError) -> &'static str {
        match error {
            crate::BrowserError::BinaryMissing { .. } => "BinaryMissing",
            crate::BrowserError::ComponentUnavailable { .. } => "ComponentUnavailable",
            crate::BrowserError::HandshakeFailed { .. } => "HandshakeFailed",
            crate::BrowserError::SpaceFailed { .. } => "SpaceFailed",
            crate::BrowserError::Config(_) => "Config",
        }
    }
}

/// Handle shared between the runtime bootstrap (writer) and the API context
/// (reader). Initialized as `disabled` so an absent section still reports a
/// well-formed state.
pub type SharedBrowserReadiness = Arc<RwLock<BrowserReadiness>>;

/// A fresh handle in the `disabled` state.
pub fn new_browser_readiness() -> SharedBrowserReadiness {
    Arc::new(RwLock::new(BrowserReadiness::disabled()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_absent_section_has_no_reason() {
        let state = BrowserReadiness::disabled();
        assert!(!state.enabled);
        assert!(!state.ready);
        assert!(state.reason.is_none());
    }

    #[test]
    fn a_failure_names_its_class() {
        let error = crate::BrowserError::HandshakeFailed {
            detail: "timeout".to_string(),
        };
        let state =
            BrowserReadiness::failed(format!("{}: {error}", BrowserReadiness::class_of(&error)));
        assert!(!state.ready);
        assert!(state
            .reason
            .as_deref()
            .unwrap()
            .starts_with("HandshakeFailed"));
    }

    #[test]
    fn space_fields_are_optional_and_round_trip() {
        let state = BrowserReadiness::ready(2).with_spaces(1, Some("ok:7".to_string()));
        assert_eq!(state.spaces_active, Some(1));
        assert_eq!(state.last_release.as_deref(), Some("ok:7"));
        let value = serde_json::to_value(&state).expect("serialize");
        assert_eq!(value["spacesActive"], 1);
        let plain = BrowserReadiness::ready(2);
        let value = serde_json::to_value(&plain).expect("serialize");
        assert!(value.get("spacesActive").is_none());
    }

    #[test]
    fn required_defaults_to_optional_and_can_be_marked_hard() {
        assert!(!BrowserReadiness::ready(2).required);
        let state = BrowserReadiness::failed("HandshakeFailed: timeout").with_required(true);
        assert!(state.required);
        assert!(!state.ready);
        let value = serde_json::to_value(&state).expect("serialize");
        assert_eq!(value["required"], true);
    }
}
