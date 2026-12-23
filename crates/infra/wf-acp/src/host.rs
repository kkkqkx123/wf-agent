//! Host ports: the reverse-request surface a connected ACP agent calls
//! back into. The connection layer owns routing and wire conversion; the
//! host implementations (engine crates) own policy: approval decisions,
//! filesystem scope enforcement, checkpoint recording and shell policy.
//!
//! Every method receives the turn cancellation token so a cancelled prompt
//! can always answer pending requests instead of leaving the agent blocked.

use async_trait::async_trait;
use std::collections::HashMap;
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

/// One permission option the agent offers for a tool call.
#[derive(Debug, Clone, PartialEq)]
pub struct AcpPermissionOptionInfo {
    pub option_id: String,
    pub name: String,
    /// Wire kind word: allow_once, allow_always, reject_once, reject_always.
    pub kind: String,
}

/// Normalized permission request handed to the host decider.
#[derive(Debug, Clone)]
pub struct AcpPermissionRequest {
    pub session_id: String,
    pub tool_call_id: String,
    pub title: String,
    pub name: Option<String>,
    /// Tool kind word from the agent (read, edit, execute, ...); absent
    /// when the agent did not classify the call.
    pub kind: Option<String>,
    pub raw_input: Option<serde_json::Value>,
    pub locations: Vec<PathBuf>,
    pub options: Vec<AcpPermissionOptionInfo>,
    /// Side-effect trust declared by the agent entry; `Unknown` is the
    /// fail-safe default and forbids automatic approval.
    pub trust: wf_types::tool::acp_connection::AcpSideEffectTrust,
}

impl AcpPermissionRequest {
    /// Find an offered option by wire kind.
    pub fn option_by_kind(&self, kind: &str) -> Option<&AcpPermissionOptionInfo> {
        self.options.iter().find(|option| option.kind == kind)
    }

    /// One-shot approval: the narrowest grant an agent can offer. The
    /// persistent variant is never selected implicitly.
    pub fn pick_allow_once(&self) -> AcpPermissionDecision {
        match self.option_by_kind("allow_once") {
            Some(option) => AcpPermissionDecision::Selected(option.option_id.clone()),
            None => AcpPermissionDecision::Cancelled,
        }
    }

    /// One-shot rejection, preferring the narrowest refusal offered.
    pub fn pick_reject_once(&self) -> AcpPermissionDecision {
        for kind in ["reject_once", "reject_always"] {
            if let Some(option) = self.option_by_kind(kind) {
                return AcpPermissionDecision::Selected(option.option_id.clone());
            }
        }
        AcpPermissionDecision::Cancelled
    }
}

/// Permission decider port carried on execution tool contexts. Engine
/// adapters implement it from the execution's approval options and human
/// handler so inner ACP permission requests follow the same policy-first
/// rules as local tool calls.
#[async_trait]
pub trait AcpPermissionDecider: Send + Sync {
    async fn decide(
        &self,
        request: &AcpPermissionRequest,
        cancel: CancellationToken,
    ) -> AcpPermissionDecision;
}

/// The decider's answer. Selected carries the exact option id to send
/// back; Cancelled ends the permission handshake without approving.
#[derive(Debug, Clone, PartialEq)]
pub enum AcpPermissionDecision {
    Selected(String),
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct AcpTerminalCreateRequest {
    pub command: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub cwd: Option<PathBuf>,
    /// Output retention limit in bytes; absent uses the host default.
    pub output_byte_limit: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct AcpTerminalOutput {
    pub output: String,
    pub truncated: bool,
    pub exit_status: Option<AcpTerminalExitStatus>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AcpTerminalExitStatus {
    pub exit_code: Option<u32>,
    pub signal: Option<String>,
}

/// Reverse-request port for one ACP session. Implementations are created
/// per prompt turn by the calling engine from its execution context
/// (approval policy and handler, file scope, checkpoint session, shell
/// policy); the connection layer only routes.
#[async_trait]
pub trait AcpHost: Send + Sync {
    /// Decide a permission request. The default fails closed: no approval
    /// channel means the agent's action does not run.
    async fn on_permission(
        &self,
        _request: &AcpPermissionRequest,
        _cancel: CancellationToken,
    ) -> AcpPermissionDecision {
        AcpPermissionDecision::Cancelled
    }

    /// Read a text file the agent asked for. `line` is 1-based; `limit`
    /// caps the number of lines returned. Err carries the message sent
    /// back to the agent as the request error.
    async fn read_text_file(
        &self,
        _path: &PathBuf,
        _line: Option<u32>,
        _limit: Option<u32>,
        _cancel: CancellationToken,
    ) -> Result<String, String> {
        Err("client does not support fs/read_text_file".to_string())
    }

    /// Write a text file the agent asked for, recording the mutation
    /// through the execution checkpoint where one is attached.
    async fn write_text_file(
        &self,
        _path: &PathBuf,
        _content: &str,
        _cancel: CancellationToken,
    ) -> Result<(), String> {
        Err("client does not support fs/write_text_file".to_string())
    }

    /// Start a terminal command on behalf of the agent and return its id.
    async fn create_terminal(
        &self,
        _request: AcpTerminalCreateRequest,
        _cancel: CancellationToken,
    ) -> Result<String, String> {
        Err("client does not support terminal/create".to_string())
    }

    /// Poll captured output for a terminal.
    async fn terminal_output(
        &self,
        _terminal_id: &str,
        _cancel: CancellationToken,
    ) -> Result<AcpTerminalOutput, String> {
        Err("client does not support terminal/output".to_string())
    }

    /// Wait for a terminal command to exit and report its status.
    async fn wait_for_terminal_exit(
        &self,
        _terminal_id: &str,
        _cancel: CancellationToken,
    ) -> Result<AcpTerminalExitStatus, String> {
        Err("client does not support terminal/wait_for_exit".to_string())
    }

    /// Kill a running terminal command.
    async fn kill_terminal(
        &self,
        _terminal_id: &str,
        _cancel: CancellationToken,
    ) -> Result<(), String> {
        Err("client does not support terminal/kill".to_string())
    }

    /// Release a terminal and drop its captured output.
    async fn release_terminal(
        &self,
        _terminal_id: &str,
        _cancel: CancellationToken,
    ) -> Result<(), String> {
        Err("client does not support terminal/release".to_string())
    }
}
