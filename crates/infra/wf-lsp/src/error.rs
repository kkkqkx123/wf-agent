//! LSP client error taxonomy. Transport layers map these categories onto
//! their own envelopes; protocol failures from the language server keep
//! the JSON-RPC code and message.

use serde_json::Value;
use thiserror::Error;

pub type LspResult<T> = Result<T, LspError>;

#[derive(Debug, Error)]
pub enum LspError {
    #[error("language server is not configured: {0}")]
    NotConfigured(String),
    #[error("language server '{0}' is disabled")]
    Disabled(String),
    #[error("language server operation timed out: {0}")]
    Timeout(String),
    #[error("language server operation cancelled: {0}")]
    Cancelled(String),
    #[error("language server capability unavailable: {0}")]
    CapabilityUnavailable(String),
    #[error("LSP protocol error: {0}")]
    Protocol(String),
    #[error("LSP connection error: {0}")]
    Connection(String),
    #[error("failed to manage language server process: {0}")]
    Process(String),
    #[error("language server returned error {code}: {message}")]
    Rpc {
        code: i64,
        message: String,
        data: Option<Value>,
    },
}

impl LspError {
    pub fn protocol(message: impl Into<String>) -> Self {
        Self::Protocol(message.into())
    }

    pub fn connection(message: impl Into<String>) -> Self {
        Self::Connection(message.into())
    }

    pub fn process(message: impl Into<String>) -> Self {
        Self::Process(message.into())
    }

    pub fn rpc(code: i64, message: impl Into<String>, data: Option<Value>) -> Self {
        Self::Rpc {
            code,
            message: message.into(),
            data,
        }
    }
}
