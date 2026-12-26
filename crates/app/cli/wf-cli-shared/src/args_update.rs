//! `wf update` subcommand arguments: CLI self-update management.

use clap::{Args, Subcommand};

/// Arguments for the `wf update` command group.
#[derive(Debug, Clone, Args)]
pub struct UpdateArgs {
    #[command(subcommand)]
    pub command: UpdateSub,
}

/// CLI self-update subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum UpdateSub {
    /// Check whether a target release is available for this platform.
    #[command(disable_version_flag = true)]
    Check {
        /// Target version to compare against (defaults to the running version).
        #[arg(long)]
        version: Option<String>,
        /// Package base URL (defaults to $WF_PACKAGE_BASE_URL or the built-in placeholder).
        #[arg(long, value_name = "URL")]
        base_url: Option<String>,
    },
    /// Download, verify, and install a target release over the running binary.
    #[command(disable_version_flag = true)]
    Apply {
        /// Target version to install (defaults to the running version).
        #[arg(long)]
        version: Option<String>,
        /// Package base URL (defaults to $WF_PACKAGE_BASE_URL or the built-in placeholder).
        #[arg(long, value_name = "URL")]
        base_url: Option<String>,
        /// Proceed when the release publishes no .sha256 checksum.
        #[arg(long)]
        allow_missing_checksum: bool,
        /// Skip the interactive confirmation prompt.
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Restore the previous binary from the update backup.
    Rollback,
    /// Report the running version, backup state, and last update result.
    Status,
}
