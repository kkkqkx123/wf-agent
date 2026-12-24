//! `call_external_agent` builtin tool handler: delegates one prompt turn
//! to a configured external ACP agent through the shared connection
//! manager, with the execution's scope, checkpoint session, cancellation
//! and permission decider wired into the session host.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

use wf_acp::session::{AcpConfigOptionSelection, AcpPromptRequest, AcpSessionSelection};
use wf_types::events::ExecutionStreamEvent;
use wf_types::tool::acp_connection::AcpConfigValue;

use crate::error::{ToolError, ToolResult};
use crate::executor::builtin_handler::{BuiltinHandlerResources, BuiltinToolHandler};
use crate::executor::trait_def::ToolExecutionContext;

fn default_wait() -> bool {
    true
}

/// Parameters of the `call_external_agent` tool.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallExternalAgentParams {
    /// Configured ACP agent id (key in acp settings).
    pub agent: String,
    pub prompt: String,
    /// Existing ACP session id to continue; absent creates a new session.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Restore the session with history replay (session/load) instead of
    /// continuing it in place. Requires the agent to support load.
    #[serde(default)]
    pub load_session: bool,
    #[serde(default)]
    pub mode: Option<String>,
    /// Session config option selections by option id (bool or value id).
    #[serde(default)]
    pub config_options: Option<HashMap<String, AcpConfigValue>>,
    /// Turn wall-clock bound in milliseconds.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default = "default_wait")]
    pub wait: bool,
    /// MCP servers declared to the agent for this session, referencing the
    /// already-configured MCP server names by entry order in settings.
    #[serde(default)]
    pub mcp_servers: Vec<String>,
}

fn session_selection(params: &CallExternalAgentParams) -> AcpSessionSelection {
    match &params.session_id {
        Some(session_id) if params.load_session => AcpSessionSelection::Load {
            session_id: session_id.clone(),
        },
        Some(session_id) => AcpSessionSelection::Existing {
            session_id: session_id.clone(),
        },
        None => AcpSessionSelection::New,
    }
}

fn outcome_value(outcome: &wf_acp::session::AcpPromptOutcome) -> Value {
    serde_json::json!({
        "result": outcome.text,
        "stop_reason": outcome.stop_reason,
        "session_id": outcome.session_id,
        "thought_text": outcome.thought_text,
        "history_text": outcome.history_text,
        "tools": outcome.tools.iter().map(|tool| serde_json::json!({
            "tool_call_id": tool.tool_call_id,
            "title": tool.title,
            "name": tool.name,
            "kind": tool.kind,
            "status": tool.status,
            "result": tool.result_text,
        })).collect::<Vec<_>>(),
        "usage": outcome.usage,
        "modes": outcome.modes,
        "current_mode": outcome.current_mode,
        "session_title": outcome.session_title,
        "config_options": outcome.config_options,
        "raw_updates_truncated": outcome.raw_updates_truncated,
        "capability_gaps": outcome.capability_gaps,
    })
}

/// Handler for the `call_external_agent` builtin tool.
pub struct CallExternalAgentHandler;

#[async_trait]
impl BuiltinToolHandler for CallExternalAgentHandler {
    fn tool_name(&self) -> &'static str {
        "call_external_agent"
    }

    async fn handle(
        &self,
        parameters: &Value,
        context: &ToolExecutionContext,
        resources: &BuiltinHandlerResources,
    ) -> ToolResult<Value> {
        let manager = resources.acp_manager.clone().ok_or_else(|| {
            ToolError::ExecutionError(
                "external ACP agents are not configured in this runtime".to_string(),
            )
        })?;
        let params: CallExternalAgentParams =
            serde_json::from_value(parameters.clone()).map_err(|e| {
                ToolError::ValidationFailed(format!("Invalid call_external_agent parameters: {e}"))
            })?;
        if params.agent.is_empty() {
            return Err(ToolError::ValidationFailed(
                "call_external_agent requires a non-empty 'agent' parameter".to_string(),
            ));
        }
        if params.prompt.is_empty() {
            return Err(ToolError::ValidationFailed(
                "call_external_agent requires a non-empty 'prompt' parameter".to_string(),
            ));
        }

        let cwd = crate::acp::workdir_for_context(context);
        let host = crate::acp::host_for_context(
            context.clone(),
            cwd.clone(),
            resources.shell_config.clone(),
            resources.sandbox.clone(),
        );
        let selection = session_selection(&params);
        let config_options: Vec<AcpConfigOptionSelection> = params
            .config_options
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|(config_id, value)| AcpConfigOptionSelection { config_id, value })
            .collect();
        let mcp_resolution = crate::acp::resolve_mcp_declarations(
            &params.mcp_servers,
            resources.mcp_manager.as_ref(),
        );
        let mcp_servers = mcp_resolution.declarations;
        let mcp_gaps = mcp_resolution.gaps;

        let parent_tx = context
            .parent_link
            .as_ref()
            .and_then(|link| link.subagent_tx.clone());
        let parent_tool_call_id = context
            .parent_link
            .as_ref()
            .and_then(|link| link.tool_call_id.clone());
        let events_sender = parent_tx.as_ref().map(|_| {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ExecutionStreamEvent>();
            let forward_tx = parent_tx.clone().expect("checked above");
            let agent_label = params.agent.clone();
            let tool_call_id = parent_tool_call_id.clone();
            tokio::spawn(async move {
                let started_id = format!("acp-{agent_label}");
                let _ = forward_tx.send(ExecutionStreamEvent::SubAgentStarted {
                    id: started_id.clone(),
                    name: agent_label,
                    tool_call_id: tool_call_id.clone(),
                    depth: None,
                    preview: None,
                    background: None,
                });
                while let Some(event) = rx.recv().await {
                    let activity = match &event {
                        ExecutionStreamEvent::ToolStart { tool_name, .. } => {
                            Some(format!("tool {tool_name}"))
                        }
                        ExecutionStreamEvent::ToolEnd { tool_name, .. } => {
                            Some(format!("tool {tool_name} done"))
                        }
                        ExecutionStreamEvent::Usage { total_tokens, .. } => {
                            Some(format!("tokens {total_tokens:?}"))
                        }
                        _ => None,
                    };
                    if let Some(activity) = activity {
                        let _ = forward_tx.send(ExecutionStreamEvent::SubAgentProgress {
                            id: started_id.clone(),
                            tool_call_id: tool_call_id.clone(),
                            activity: Some(activity),
                            output_tokens: None,
                            tool_uses: None,
                        });
                    }
                }
            });
            tx
        });

        let mut request = AcpPromptRequest::text_turn(
            params.agent.clone(),
            cwd,
            selection,
            params.prompt.clone(),
            host,
        );
        request.events = events_sender;
        request.cancellation = context.cancellation.clone();
        request.timeout = params.timeout_ms.map(Duration::from_millis);
        request.mode = params.mode.clone();
        request.config_options = config_options;
        request.mcp_servers = mcp_servers;

        if !params.wait {
            // Detached dispatch: the connection manager's background
            // registry retains the outcome for external_agent_result
            // instead of dropping it into a log line. New sessions are
            // allowed; the created session id arrives with the result.
            request.events = None;
            let background_id = manager.run_prompt_background(request);
            return Ok(serde_json::json!({
                "agent": params.agent,
                "status": "running",
                "background": true,
                "background_id": background_id,
                "session_id": params.session_id,
                "capability_gaps": mcp_gaps,
            }));
        }

        let result = manager.run_prompt(request).await;
        let success = matches!(&result, Ok(outcome) if outcome.stop_reason == "end_turn");
        if let Some(tx) = &parent_tx {
            let _ = tx.send(ExecutionStreamEvent::SubAgentEnded {
                id: format!("acp-{}", params.agent),
                name: params.agent.clone(),
                success,
                tool_call_id: parent_tool_call_id.clone(),
                background: None,
            });
        }
        let mut outcome = result.map_err(|error| match &error {
            wf_acp::AcpError::Cancelled { .. } => ToolError::Cancelled {
                tool_id: "call_external_agent".to_string(),
            },
            other => ToolError::ExecutionError(format!(
                "external ACP agent '{}' failed: {other}{}",
                params.agent,
                other
                    .session_id()
                    .map(|session_id| format!(" (session_id: '{session_id}')"))
                    .unwrap_or_default()
            )),
        })?;
        outcome.capability_gaps.extend(mcp_gaps);
        match outcome.stop_reason.as_str() {
            "end_turn" => Ok(outcome_value(&outcome)),
            "cancelled" => Err(ToolError::Cancelled {
                tool_id: "call_external_agent".to_string(),
            }),
            other => Err(ToolError::ExecutionError(format!(
                "external ACP agent '{}' stopped with reason '{}' (session_id: '{}')",
                params.agent, other, outcome.session_id
            ))),
        }
    }
}

/// Parameters of the `external_agent_result` tool.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalAgentResultParams {
    /// Background turn id returned by `call_external_agent` with `wait=false`.
    pub background_id: String,
}

/// Handler reading one detached turn back from the manager registry.
pub struct ExternalAgentResultHandler;

#[async_trait]
impl BuiltinToolHandler for ExternalAgentResultHandler {
    fn tool_name(&self) -> &'static str {
        "external_agent_result"
    }

    async fn handle(
        &self,
        parameters: &Value,
        _context: &ToolExecutionContext,
        resources: &BuiltinHandlerResources,
    ) -> ToolResult<Value> {
        let manager = resources.acp_manager.clone().ok_or_else(|| {
            ToolError::ExecutionError(
                "external ACP agents are not configured in this runtime".to_string(),
            )
        })?;
        let params: ExternalAgentResultParams = serde_json::from_value(parameters.clone())
            .map_err(|e| {
                ToolError::ValidationFailed(format!(
                    "Invalid external_agent_result parameters: {e}"
                ))
            })?;
        if params.background_id.is_empty() {
            return Err(ToolError::ValidationFailed(
                "external_agent_result requires a non-empty 'background_id' parameter".to_string(),
            ));
        }
        let record = manager
            .background_turn(&params.background_id)
            .ok_or_else(|| {
                ToolError::ExecutionError(format!(
                    "unknown external-agent background turn '{}'",
                    params.background_id
                ))
            })?;
        let mut value = serde_json::json!({
            "background_id": record.background_id,
            "agent": record.agent_id,
            "status": record.status,
            "session_id": record.session_id,
        });
        if let Some(outcome) = &record.outcome {
            value["session_id"] = serde_json::json!(outcome.session_id);
            value["outcome"] = outcome_value(outcome);
        }
        if let Some(error) = &record.error {
            value["error"] = serde_json::json!(error);
        }
        Ok(value)
    }
}
