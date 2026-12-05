//! Call-chain failures of the remote-tool client.
//!
//! These errors mean "invoking the backend failed" (missing binary, failed
//! spawn, timeout, broken protocol). A tool that ran and reported
//! `success=false` is not an error here; it arrives as a normal
//! [`super::types::RemoteToolOutcome`] so the upper layer can map it to a
//! tool-level failure instead of an upstream failure.

use std::fmt;

/// Call-chain failure of one remote-tool invocation.
#[derive(Debug, Clone, PartialEq)]
pub enum RemoteToolError {
    /// The ssh-wrapper binary is not on PATH or not executable.
    BinaryNotFound(String),
    /// The subprocess could not be spawned.
    SpawnFailed(String),
    /// Neither the call nor the config named a connection.
    NoConnection,
    /// The requested connection is outside the configured allowlist.
    Forbidden(String),
    /// The outer watchdog fired; the child was terminated.
    Timeout { timeout_ms: u64 },
    /// The backend exited non-zero: its own usage error, never a tool
    /// failure (tool failures exit zero with `success=false`).
    NonZeroExit { code: i32, stderr: String },
    /// Stdout was not a decodable tool envelope.
    Protocol(String),
    /// Local IO failure outside the subprocess itself.
    Io(String),
}

impl RemoteToolError {
    /// Whether retrying the same call may succeed. Timeouts and connection
    /// failures are transient; usage errors and undecodable output are not.
    pub fn retryable(&self) -> bool {
        match self {
            RemoteToolError::Timeout { .. } => true,
            RemoteToolError::SpawnFailed(_)
            | RemoteToolError::Io(_)
            | RemoteToolError::BinaryNotFound(_) => true,
            RemoteToolError::NoConnection
            | RemoteToolError::Forbidden(_)
            | RemoteToolError::NonZeroExit { .. }
            | RemoteToolError::Protocol(_) => false,
        }
    }
}

impl fmt::Display for RemoteToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RemoteToolError::BinaryNotFound(detail) => {
                write!(f, "remote-tool binary not found: {detail}")
            }
            RemoteToolError::SpawnFailed(detail) => {
                write!(f, "remote-tool subprocess failed to spawn: {detail}")
            }
            RemoteToolError::NoConnection => {
                write!(
                    f,
                    "remote-tool call names no connection and none is configured"
                )
            }
            RemoteToolError::Forbidden(name) => {
                write!(f, "remote-tool connection '{name}' is not allowed")
            }
            RemoteToolError::Timeout { timeout_ms } => {
                write!(f, "remote-tool call timed out after {timeout_ms} ms")
            }
            RemoteToolError::NonZeroExit { code, stderr } => {
                write!(f, "remote-tool backend exited with status {code}: {stderr}")
            }
            RemoteToolError::Protocol(detail) => {
                write!(f, "remote-tool protocol error: {detail}")
            }
            RemoteToolError::Io(detail) => write!(f, "remote-tool io error: {detail}"),
        }
    }
}

impl std::error::Error for RemoteToolError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryability_separates_transient_from_permanent() {
        assert!(RemoteToolError::Timeout { timeout_ms: 1 }.retryable());
        assert!(RemoteToolError::SpawnFailed("x".into()).retryable());
        assert!(RemoteToolError::BinaryNotFound("x".into()).retryable());
        assert!(!RemoteToolError::NoConnection.retryable());
        assert!(!RemoteToolError::Forbidden("other".into()).retryable());
        assert!(!RemoteToolError::NonZeroExit {
            code: 2,
            stderr: "usage".into()
        }
        .retryable());
        assert!(!RemoteToolError::Protocol("bad".into()).retryable());
    }
}
