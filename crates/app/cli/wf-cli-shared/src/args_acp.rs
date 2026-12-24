//! External ACP agent subcommand arguments (list, probe, authenticate,
//! direct sessions).

use clap::Subcommand;

/// External ACP agent subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum AcpSub {
    /// List configured external ACP agents with passive status.
    List,
    /// Probe one agent (initialize-only negotiation, then disconnect).
    Probe {
        /// Configured agent id.
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Authenticate one agent with an advertised auth method id.
    Authenticate {
        /// Configured agent id.
        #[arg(value_name = "ID")]
        id: String,
        /// Auth method id from the agent's snapshot.
        #[arg(long = "method", value_name = "METHOD")]
        method: String,
    },
    /// Create a direct session bound to one configured agent.
    SessionCreate {
        /// Configured agent id.
        #[arg(long = "agent", value_name = "ID")]
        agent: String,
        /// Working directory for the session; defaults to the server cwd.
        #[arg(long)]
        cwd: Option<String>,
        /// Existing ACP session id to restore on the first turn.
        #[arg(long = "acp-session", value_name = "SESSION_ID")]
        acp_session: Option<String>,
        /// Restore the existing session with history replay on first turn.
        #[arg(long = "load")]
        load: bool,
    },
    /// Run one prompt turn inside a direct session.
    SessionTurn {
        /// Direct session id from `session-create`.
        #[arg(value_name = "SESSION_ID")]
        session: String,
        /// Prompt text for the turn.
        #[arg(value_name = "PROMPT")]
        prompt: String,
        /// Session mode to select for the turn.
        #[arg(long)]
        mode: Option<String>,
        /// Turn wall-clock bound in milliseconds.
        #[arg(long = "timeout-ms", value_name = "MS")]
        timeout_ms: Option<u64>,
    },
    /// Read a direct session with its folded turn history.
    SessionGet {
        /// Direct session id.
        #[arg(value_name = "SESSION_ID")]
        session: String,
    },
    /// Delete a direct session (cancels an in-flight turn).
    SessionDelete {
        /// Direct session id.
        #[arg(value_name = "SESSION_ID")]
        session: String,
    },
}
