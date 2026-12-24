//! ACP integration inside the tool layer: the canonical host adapter
//! (permission translation, scoped filesystem, managed terminals) and
//! the `call_external_agent` builtin tool handler.
//!
//! `workdir_for_context` and `host_for_context` are the single assembly
//! path every ACP posture (tool, workflow node, direct session) shares:
//! working directory derives from the execution file scope, and the
//! host is built from the same wiring slots (shell config, sandbox) so
//! policy cannot drift between postures.

use std::path::PathBuf;
use std::sync::Arc;

use wf_shell::config::ShellToolConfig;

use crate::executor::trait_def::ToolExecutionContext;

pub mod builtin_handler;
pub mod host;
pub mod mcp_declarations;

pub use builtin_handler::{
    CallExternalAgentHandler, CallExternalAgentParams, ExternalAgentResultHandler,
    ExternalAgentResultParams,
};
pub use host::{synthetic_approval_request, ToolAcpHost};
pub use mcp_declarations::{resolve_mcp_declarations, McpDeclarationResolution};

/// Working directory for one execution: its file-scope workdir when the
/// scope carries one, else the process working directory.
pub fn workdir_for_context(context: &ToolExecutionContext) -> PathBuf {
    if let Some(workdir) = context
        .file_scope
        .as_ref()
        .and_then(|scope| scope.workdir.as_ref())
    {
        return PathBuf::from(workdir);
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Build the canonical ACP host for one execution context from the
/// runtime wiring slots. Missing shell wiring denies terminal creation
/// (see `ToolAcpHost::from_wiring`) instead of falling back to defaults.
pub fn host_for_context(
    context: ToolExecutionContext,
    cwd: PathBuf,
    shell_config: Option<Arc<ShellToolConfig>>,
    sandbox: Option<Arc<wf_sandbox::SandboxRuntime>>,
) -> Arc<ToolAcpHost> {
    Arc::new(ToolAcpHost::from_wiring(
        context,
        cwd,
        shell_config,
        sandbox,
    ))
}
