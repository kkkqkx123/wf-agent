//! `call_external_agent` builtin tool handler: delegates one prompt turn
//! to a configured external ACP agent through the shared connection
//! manager, with the execution's scope, checkpoint session, cancellation
//! and permission decider wired into the session host.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use wf_acp::session::{AcpConfigOptionSelection, AcpPromptRequest, AcpSessionSelection};
use wf_types::events::ExecutionStreamEvent;
use wf_types::tool::acp_connection::{AcpConfigValue, AcpContentBlock, AcpMcpServerDecl};

use crate::acp::host::ToolAcpHost;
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

fn working_dir(context: &ToolExecutionContext) -> PathBuf {
    if let Some(workdir) = context
        .file_scope
        .as_ref()
        .and_then(|scope| scope.workdir.as_ref())
    {
        return PathBuf::from(workdir);
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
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
        "config_options": outcome.config_options,
        "raw_updates": outcome.raw_updates,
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

        let cwd = working_dir(context);
        let shell_config = resources
            .shell_config
            .as_ref()
            .map(|config| (**config).clone())
            .unwrap_or_default();
        let host = Arc::new(ToolAcpHost::new(
            context.clone(),
            cwd.clone(),
            shell_config,
            resources.sandbox.clone(),
        ));
        let selection = session_selection(&params);
        let config_options: Vec<AcpConfigOptionSelection> = params
            .config_options
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|(config_id, value)| AcpConfigOptionSelection { config_id, value })
            .collect();
        let mcp_servers = mcp_declarations(&params.mcp_servers, resources);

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

        let request = AcpPromptRequest {
            agent_id: params.agent.clone(),
            cwd,
            session: selection,
            content: vec![AcpContentBlock::Text {
                text: params.prompt.clone(),
            }],
            host,
            events: events_sender,
            cancellation: context.cancellation.clone(),
            timeout: params.timeout_ms.map(Duration::from_millis),
            system_prompt: None,
            mode: params.mode.clone(),
            config_options,
            mcp_servers,
        };

        if !params.wait {
            let manager_clone = manager.clone();
            let agent_label = params.agent.clone();
            tokio::spawn(async move {
                match manager_clone.run_prompt(request).await {
                    Ok(_) => {}
                    Err(error) => {
                        tracing::warn!(agent = %agent_label, error = %error, "background ACP prompt failed");
                    }
                }
            });
            return Ok(serde_json::json!({
                "agent": params.agent,
                "status": "running",
                "background": true,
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
        let outcome = result.map_err(|error| match error {
            wf_acp::AcpError::Cancelled(_) => ToolError::Cancelled {
                tool_id: "call_external_agent".to_string(),
            },
            other => ToolError::ExecutionError(format!(
                "external ACP agent '{}' failed: {other}",
                params.agent
            )),
        })?;
        match outcome.stop_reason.as_str() {
            "end_turn" => Ok(outcome_value(&outcome)),
            "cancelled" => Err(ToolError::Cancelled {
                tool_id: "call_external_agent".to_string(),
            }),
            other => Err(ToolError::ExecutionError(format!(
                "external ACP agent '{}' stopped with reason '{}'",
                params.agent, other
            ))),
        }
    }
}

/// Resolve declared MCP server names against the runtime MCP manager when
/// present. Unknown names are skipped with a warning: declaration must
/// never fail the turn for an unrelated settings typo in another entry.
fn mcp_declarations(
    names: &[String],
    resources: &BuiltinHandlerResources,
) -> Vec<AcpMcpServerDecl> {
    if names.is_empty() {
        return Vec::new();
    }
    let Some(manager) = &resources.mcp_manager else {
        if !names.is_empty() {
            tracing::warn!(
                requested = ?names,
                "ACP mcp_servers requested but no MCP manager is wired"
            );
        }
        return Vec::new();
    };
    let mut declarations = Vec::new();
    for name in names {
        let Some(config) = manager
            .registry()
            .get(name)
            .map(|entry| entry.config.clone())
        else {
            tracing::warn!(server = %name, "ACP mcp_servers entry names an unknown MCP server");
            continue;
        };
        match config {
            wf_types::tool::mcp_connection::McpServerConfig::Stdio(stdio) => {
                declarations.push(AcpMcpServerDecl::Stdio {
                    name: name.clone(),
                    command: stdio.command,
                    args: stdio.args,
                    env: stdio.env.map(|env| {
                        env.into_iter()
                            .map(|(key, value)| {
                                let text = match value {
                                    Value::String(text) => text,
                                    other => other.to_string(),
                                };
                                (key, text)
                            })
                            .collect()
                    }),
                });
            }
            wf_types::tool::mcp_connection::McpServerConfig::StreamableHttp(http) => {
                declarations.push(AcpMcpServerDecl::Http {
                    name: name.clone(),
                    url: http.url,
                    headers: http.headers,
                });
            }
        }
    }
    declarations
}
