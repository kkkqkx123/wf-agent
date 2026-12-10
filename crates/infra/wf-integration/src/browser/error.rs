//! Browser-use failure classes.
//!
//! Each variant names a repair the operator can perform. The assembly layer
//! turns a required failure into a startup error and an optional one into a
//! warning, so the variant text is the only thing that reaches the log.

use std::fmt;

/// Why the browser backend could not be brought up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserError {
    /// The configured executable is not usable.
    BinaryMissing { binary: String, detail: String },
    /// The component store could not provide the pinned executable.
    ComponentUnavailable { id: String, detail: String },
    /// The startup probe did not complete in time or reported failure.
    HandshakeFailed { detail: String },
    /// A TaskSpace could not be created or released.
    SpaceFailed { detail: String },
    /// The section itself is inconsistent.
    Config(String),
}

impl BrowserError {
    /// Whether the failure is about missing material rather than a broken
    /// configuration. Missing material is retryable by installing the
    /// browser or fixing permissions; a configuration error needs an edit.
    pub fn is_missing_material(&self) -> bool {
        matches!(
            self,
            BrowserError::BinaryMissing { .. } | BrowserError::ComponentUnavailable { .. }
        )
    }
}

impl fmt::Display for BrowserError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BrowserError::BinaryMissing { binary, detail } => write!(
                f,
                "browser executable '{binary}' is not usable: {detail}; install ego-lite through \
                 the component store or point [browser].binary at an absolute path"
            ),
            BrowserError::ComponentUnavailable { id, detail } => write!(
                f,
                "browser component '{id}' is unavailable: {detail}"
            ),
            BrowserError::HandshakeFailed { detail } => {
                write!(f, "browser backend is unreachable: {detail}")
            }
            BrowserError::SpaceFailed { detail } => {
                write!(f, "browser task space failed: {detail}")
            }
            BrowserError::Config(detail) => write!(f, "invalid browser config: {detail}"),
        }
    }
}

impl std::error::Error for BrowserError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_material_is_distinct_from_bad_config() {
        assert!(BrowserError::BinaryMissing {
            binary: "ego-browser".to_string(),
            detail: "not found".to_string(),
        }
        .is_missing_material());
        assert!(!BrowserError::Config("blank binary".to_string()).is_missing_material());
        assert!(!BrowserError::HandshakeFailed {
            detail: "timeout".to_string()
        }
        .is_missing_material());
    }

    #[test]
    fn messages_name_the_repair() {
        let text = BrowserError::BinaryMissing {
            binary: "ego-browser".to_string(),
            detail: "not found".to_string(),
        }
        .to_string();
        assert!(text.contains("component store"), "{text}");
    }
}
