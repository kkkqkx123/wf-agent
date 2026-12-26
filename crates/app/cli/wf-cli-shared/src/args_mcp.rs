//! `wf mcp` subcommand arguments: OAuth 2.1 authorization for MCP servers.

use std::path::PathBuf;

use clap::{Args, Subcommand};

/// Arguments for the `wf mcp` command group.
#[derive(Debug, Clone, Args)]
pub struct McpArgs {
    #[command(subcommand)]
    pub command: McpSub,
}

/// MCP OAuth token management subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum McpSub {
    /// Authorize an OAuth-protected MCP server (Authorization Code + PKCE).
    Login {
        /// MCP server name declared in mcp-oauth.json.
        server: String,
        /// Global settings directory holding mcp-oauth.json and the token
        /// store. Defaults to $WF_SETTINGS_DIR or ~/.config/wf.
        #[arg(long, value_name = "DIR")]
        settings_dir: Option<PathBuf>,
        /// Project root holding .wf/mcp-oauth.json. Defaults to the global
        /// --directory option or the current directory.
        #[arg(long, value_name = "DIR")]
        project_root: Option<PathBuf>,
        /// Print the authorization URL instead of opening a browser.
        #[arg(long)]
        no_browser: bool,
        /// Disable the loopback callback listener and paste the final
        /// redirect URL manually instead.
        #[arg(long)]
        no_loopback: bool,
        /// Seconds to wait for the authorization callback.
        #[arg(long, default_value_t = 300)]
        timeout_secs: u64,
    },
    /// Show OAuth configuration and token state for MCP servers.
    Status {
        /// Global settings directory (see `login`).
        #[arg(long, value_name = "DIR")]
        settings_dir: Option<PathBuf>,
        /// Project root (see `login`).
        #[arg(long, value_name = "DIR")]
        project_root: Option<PathBuf>,
    },
    /// Remove the stored OAuth token for an MCP server.
    Logout {
        /// MCP server name whose token should be removed.
        server: String,
        /// Global settings directory (see `login`).
        #[arg(long, value_name = "DIR")]
        settings_dir: Option<PathBuf>,
        /// Project root (see `login`).
        #[arg(long, value_name = "DIR")]
        project_root: Option<PathBuf>,
    },
}
