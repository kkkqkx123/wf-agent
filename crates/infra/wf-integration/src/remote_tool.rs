//! Remote tool backend over the ssh-wrapper CLI.
//!
//! The typed subprocess client lives here; execution semantics (explicit
//! tools, proxy overrides) live in `wf-tools`. The only shared surface is
//! [`SshWrapperClient`] plus the config, error and wire types below.

pub mod client;
pub mod config;
pub mod error;
pub mod mcp;
pub mod path;
pub mod readiness;
pub mod types;

pub use client::{SharedRemoteToolClient, SshWrapperClient};
pub use config::{
    RemoteToolConfig, DEFAULT_REMOTE_TOOL_MAX_OUTPUT_BYTES, DEFAULT_REMOTE_TOOL_TIMEOUT_MS,
    REMOTE_TOOL_TIMEOUT_SLACK_MS,
};
pub use error::RemoteToolError;
pub use mcp::{RemoteToolMcpConfig, RemoteToolMcpProfile, RemoteToolMcpTransport};
pub use path::resolve_remote_path;
pub use readiness::{new_remote_tool_readiness, RemoteToolReadiness, SharedRemoteToolReadiness};
pub use types::{namespaced_tool_id, RemoteToolFailure, RemoteToolOutcome, RemoteToolSpec};
