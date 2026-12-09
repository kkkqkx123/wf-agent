//! Computer-use integration: how a desktop driver speaking MCP is reached.
//!
//! `cua-driver` exposes the desktop through the same tool registry whether it
//! runs as a `mcp` subprocess or behind an HTTP `/mcp` endpoint, so this
//! module only owns the transport half: the validated configuration, the
//! executable and credential resolution, the MCP server descriptor handed to
//! the engine's connection manager, and the failure classes a caller can act
//! on. Tool semantics, risk, approval and session policy live in the engine.
//!
//! Nothing here knows a tool name on purpose: the catalogue is discovered at
//! assembly time, and driver inputs carry cross-field constraints that a
//! second schema copy would silently drift away from.

pub mod config;
pub mod error;
pub mod readiness;
pub mod resolve;

pub use config::{
    ComputerBackend, ComputerConfig, ComputerGrantScope, ComputerPermissionMode, ComputerTextMode,
    DEFAULT_COMPUTER_BINARY, DEFAULT_COMPUTER_CALL_TIMEOUT_MS, DEFAULT_COMPUTER_COMPONENT,
    DEFAULT_COMPUTER_SERVER_NAME, DEFAULT_COMPUTER_SESSION_IDLE_RENEWAL_MS,
    DEFAULT_COMPUTER_STARTUP_TIMEOUT_MS, DRIVER_SESSION_IDLE_TTL_MS,
    MAX_COMPUTER_SESSION_IDLE_RENEWAL_MS,
};
pub use error::ComputerError;
pub use readiness::{
    new_readiness, ComputerReadiness, SharedComputerReadiness,
};
pub use resolve::{computer_server_config, resolve_computer_token};
