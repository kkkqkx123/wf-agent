//! Computer-use failure classes.
//!
//! Each variant names a repair the operator can perform, because "the driver
//! is unavailable" is not actionable on its own. The assembly layer turns a
//! required failure into a startup error and an optional one into a warning,
//! so the variant text is the only thing that reaches the log.

use std::fmt;

/// Why the computer backend could not be brought up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComputerError {
    /// The configured executable is not usable.
    BinaryMissing { binary: String, detail: String },
    /// The component store could not provide the pinned executable.
    ComponentUnavailable { id: String, detail: String },
    /// A bearer token was configured but could not be read.
    TokenUnreadable { source: String, detail: String },
    /// The driver handshake or tool discovery failed.
    HandshakeFailed {
        backend: &'static str,
        detail: String,
    },
    /// The backend answered but exposed no tools.
    CatalogEmpty { server: String },
    /// The section itself is inconsistent.
    Config(String),
}

impl ComputerError {
    /// Whether the failure is about missing material rather than a broken
    /// configuration. Missing material is retryable by installing or fixing
    /// permissions; a configuration error needs an edit.
    pub fn is_missing_material(&self) -> bool {
        matches!(
            self,
            ComputerError::BinaryMissing { .. }
                | ComputerError::ComponentUnavailable { .. }
                | ComputerError::TokenUnreadable { .. }
        )
    }
}

impl fmt::Display for ComputerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ComputerError::BinaryMissing { binary, detail } => write!(
                f,
                "computer driver '{binary}' is not usable: {detail}; install it through the \
                 component store or point [computer].binary at an absolute path"
            ),
            ComputerError::ComponentUnavailable { id, detail } => write!(
                f,
                "computer driver component '{id}' is unavailable: {detail}"
            ),
            ComputerError::TokenUnreadable { source, detail } => write!(
                f,
                "computer bearer token source '{source}' is unreadable: {detail}"
            ),
            ComputerError::HandshakeFailed { backend, detail } => {
                write!(f, "computer backend '{backend}' is unreachable: {detail}")
            }
            ComputerError::CatalogEmpty { server } => write!(
                f,
                "computer backend '{server}' exposed no tools; check that the desktop session and \
                 the driver permissions are available"
            ),
            ComputerError::Config(detail) => write!(f, "invalid computer config: {detail}"),
        }
    }
}

impl std::error::Error for ComputerError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_material_is_distinct_from_bad_config() {
        assert!(ComputerError::BinaryMissing {
            binary: "cua-driver".to_string(),
            detail: "not found".to_string(),
        }
        .is_missing_material());
        assert!(!ComputerError::Config("blank url".to_string()).is_missing_material());
    }

    #[test]
    fn messages_name_the_repair() {
        let text = ComputerError::BinaryMissing {
            binary: "cua-driver".to_string(),
            detail: "not found".to_string(),
        }
        .to_string();
        assert!(text.contains("component store"), "{text}");
    }
}
