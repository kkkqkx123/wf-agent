//! External ACP agent surface: configured-agent listing, passive status
//! reads, explicit probing and direct one-turn prompts against external
//! agents. Direct prompts scope filesystem access to the working
//! directory and route permission requests through the host approval
//! wiring (policy first, human interaction on Ask, fail closed).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use wf_acp::session::{
    AcpConfigOptionSelection, AcpPromptOutcome, AcpPromptRequest, AcpSessionSelection,
};
use wf_execution_shared::acp_permission_decider;
use wf_types::config::file_scope::ResolvedFileScope;
use wf_types::tool::acp_connection::{
    AcpAgentConfig, AcpCapabilitySnapshot, AcpConfigValue, AcpContentBlock, AcpServerStatus,
};

use crate::infra::context::ApiContext;
use crate::workflow::tool_approval_handler::{host_approval_options, InteractionApprovalHandler};

/// One configured external agent as seen by management surfaces.
#[derive(Debug, Clone)]
pub struct AcpAgentInfo {
    pub agent_id: String,
    pub config: AcpAgentConfig,
    pub status: AcpServerStatus,
    /// Latest negotiation snapshot; absent until a connection succeeds.
    pub snapshot: Option<AcpCapabilitySnapshot>,
}

/// Direct one-turn prompt against an external agent.
#[derive(Debug, Clone)]
pub struct AcpDirectPromptRequest {
    pub agent_id: String,
    pub prompt: String,
    pub session_id: Option<String>,
    pub load_session: bool,
    /// Working directory for the session; absent uses the process cwd.
    pub cwd: Option<PathBuf>,
    pub mode: Option<String>,
    pub config_options: Option<HashMap<String, AcpConfigValue>>,
    /// Turn wall-clock bound in milliseconds.
    pub timeout_ms: Option<u64>,
    pub system_prompt: Option<String>,
}

/// List configured external agents with their current status and latest
/// capability snapshot. Never starts a connection.
pub fn acp_agents(ctx: &ApiContext) -> Vec<AcpAgentInfo> {
    let Some(manager) = &ctx.acp_manager else {
        return Vec::new();
    };
    manager
        .list_agent_ids()
        .into_iter()
        .filter_map(|agent_id| {
            let config = manager.config(&agent_id)?;
            Some(AcpAgentInfo {
                status: manager
                    .status(&agent_id)
                    .unwrap_or(AcpServerStatus::Disconnected),
                snapshot: manager.snapshot(&agent_id),
                agent_id,
                config,
            })
        })
        .collect()
}

/// Explicit probe: initialize a short-lived connection, capture the
/// negotiation snapshot, then disconnect. No session is started.
pub async fn acp_probe(ctx: &ApiContext, agent_id: &str) -> Result<AcpCapabilitySnapshot, String> {
    let manager = ctx
        .acp_manager
        .as_ref()
        .ok_or_else(|| "external ACP agents are not configured in this runtime".to_string())?;
    manager
        .probe(agent_id)
        .await
        .map_err(|error| error.to_string())
}

fn direct_scope(cwd: &PathBuf) -> ResolvedFileScope {
    let root = cwd.display().to_string();
    ResolvedFileScope {
        enabled: true,
        read_prefixes: vec![root.clone()],
        write_prefixes: vec![root.clone()],
        checkpoint_prefixes: vec![root.clone()],
        untracked_write_prefixes: Vec::new(),
        workdir: Some(root),
    }
}

/// Run one direct prompt turn against an external agent.
pub async fn acp_run_prompt(
    ctx: &ApiContext,
    request: AcpDirectPromptRequest,
) -> Result<AcpPromptOutcome, String> {
    let manager = ctx
        .acp_manager
        .as_ref()
        .ok_or_else(|| "external ACP agents are not configured in this runtime".to_string())?
        .clone();
    if request.agent_id.is_empty() || request.prompt.is_empty() {
        return Err("agent and prompt are required".to_string());
    }
    let cwd = request
        .cwd
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let execution_id = wf_common::generate_id();

    // Host approval wiring: policy options always resolve (balanced
    // defaults when the host did not configure approval), the human
    // interaction handler attaches only when host approval is enabled.
    let options = host_approval_options(ctx);
    let handler: Option<Arc<dyn wf_execution_shared::approval::ToolApprovalHandler>> = if ctx
        .tool_approval
        .as_ref()
        .is_some_and(|config| config.enabled)
    {
        Some(Arc::new(InteractionApprovalHandler::new(
            ctx,
            execution_id.clone(),
        )))
    } else {
        None
    };
    let decider = acp_permission_decider(Some(options), handler);

    let scope = direct_scope(&cwd);
    let mut tool_ctx =
        wf_tools::executor::trait_def::ToolExecutionContext::new(execution_id.clone())
            .with_file_scope(Some(scope.clone()))
            .with_acp_permission_decider(decider);
    if let Some(checkpoint_manager) = ctx.file_checkpoint_manager() {
        if let Ok(session) = wf_checkpoint::CheckpointSession::new_with_scope(
            checkpoint_manager.clone(),
            &execution_id,
            None,
            Some(scope),
        ) {
            tool_ctx = tool_ctx.with_checkpoint_session(Some(session));
        }
    }

    let shell_config = ctx
        .tool_registry
        .shell_config()
        .map(|config| (*config).clone())
        .unwrap_or_default();
    let host = Arc::new(wf_tools::acp::host::ToolAcpHost::new(
        tool_ctx,
        cwd.clone(),
        shell_config,
        Some(ctx.sandbox.clone()),
    ));
    let selection = match &request.session_id {
        Some(session_id) if request.load_session => AcpSessionSelection::Load {
            session_id: session_id.clone(),
        },
        Some(session_id) => AcpSessionSelection::Existing {
            session_id: session_id.clone(),
        },
        None => AcpSessionSelection::New,
    };
    let config_options: Vec<AcpConfigOptionSelection> = request
        .config_options
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|(config_id, value)| AcpConfigOptionSelection { config_id, value })
        .collect();

    manager
        .run_prompt(AcpPromptRequest {
            agent_id: request.agent_id.clone(),
            cwd,
            session: selection,
            content: vec![AcpContentBlock::Text {
                text: request.prompt.clone(),
            }],
            host,
            events: None,
            cancellation: None,
            timeout: request.timeout_ms.map(Duration::from_millis),
            system_prompt: request.system_prompt.clone(),
            mode: request.mode.clone(),
            config_options,
            mcp_servers: Vec::new(),
        })
        .await
        .map_err(|error| error.to_string())
}
