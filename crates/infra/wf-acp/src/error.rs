//! ACP client error type. Wire errors from the SDK keep their code and
//! message; configuration and lifecycle failures stay distinguishable.

use thiserror::Error;

pub type AcpResult<T> = Result<T, AcpError>;

#[derive(Debug, Error)]
pub enum AcpError {
    #[error("ACP agent '{0}' is not configured")]
    NotConfigured(String),
    #[error("ACP agent '{0}' is disabled")]
    Disabled(String),
    #[error("ACP operation timed out: {0}")]
    Timeout(String),
    #[error("ACP operation cancelled: {0}")]
    Cancelled(String),
    #[error("ACP capability unavailable: {0}")]
    CapabilityUnavailable(String),
    #[error("ACP protocol error: {0}")]
    Protocol(String),
    #[error("ACP connection error: {0}")]
    Connection(String),
    #[error("ACP host error: {0}")]
    Host(String),
}

impl AcpError {
    pub fn protocol(message: impl Into<String>) -> Self {
        Self::Protocol(message.into())
    }

    pub fn connection(message: impl Into<String>) -> Self {
        Self::Connection(message.into())
    }
}

impl From<agent_client_protocol::Error> for AcpError {
    fn from(error: agent_client_protocol::Error) -> Self {
        Self::Protocol(error.to_string())
    }
}
