//! ACP_AGENT node handler: delegates one prompt turn to a configured
//! external ACP agent as a black-box workflow step. Deterministic graph
//! execution stays with the workflow engine; the external agent owns its
//! own model, tools and loop inside the turn.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use wf_acp::session::{AcpConfigOptionSelection, AcpPromptRequest, AcpSessionSelection};
use wf_acp::AcpConnectionManager;
use wf_execution_shared::context::{NodeExecutionContext, NodeExecutionResult};
use wf_types::events::{BaseEvent, EventType, ExecutionStreamEvent};
use wf_types::node::StaticNodeType;
use wf_types::tool::acp_connection::{AcpConfigValue, AcpContentBlock, AcpMcpServerDecl};
use wf_types::workflow::error_branch::{NodeErrorCategory, NodeFailureSource};

use crate::error::{WorkflowError, WorkflowResult};
use crate::handler::NodeHandler;

/// Node configuration for one ACP_AGENT step.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcpAgentNodeConfig {
    /// Configured ACP agent id.
    pub agent: String,
    /// Prompt template; `{{variable}}` placeholders resolve from node
    /// variables. Absent derives the prompt from the node input.
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub load_session: bool,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub config_options: Option<HashMap<String, AcpConfigValue>>,
    /// Turn wall-clock bound in milliseconds.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Names of configured MCP servers declared to the agent.
    #[serde(default)]
    pub mcp_servers: Vec<String>,
}

pub struct AcpAgentHandler {
    acp_manager: Option<Arc<AcpConnectionManager>>,
    file_checkpoint: Option<wf_checkpoint::FileCheckpointManager>,
}

impl AcpAgentHandler {
    pub fn new() -> Self {
        Self {
            acp_manager: None,
            file_checkpoint: None,
        }
    }

    pub fn with_acp_manager(mut self, manager: Option<Arc<AcpConnectionManager>>) -> Self {
        self.acp_manager = manager;
        self
    }

    pub fn with_file_checkpoint_opt(
        mut self,
        manager: Option<wf_checkpoint::FileCheckpointManager>,
    ) -> Self {
        self.file_checkpoint = manager;
        self
    }
}

impl Default for AcpAgentHandler {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeHandler for AcpAgentHandler {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::AcpAgent
    }

    async fn execute(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
        self.execute_inner(ctx).await.map_err(Into::into)
    }
}

fn prompt_from_input(input: &Value) -> String {
    match input {
        Value::String(text) => text.clone(),
        Value::Object(map) => {
            for key in ["prompt", "message", "text", "result"] {
                if let Some(text) = map.get(key).and_then(|v| v.as_str()) {
                    return text.to_string();
                }
            }
            input.to_string()
        }
        other => other.to_string(),
    }
}

fn render_prompt(template: &str, variables: &std::collections::HashMap<String, Value>) -> String {
    let vars: HashMap<String, String> = variables
        .iter()
        .map(|(key, value)| {
            let text = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            (key.clone(), text)
        })
        .collect();
    wf_common::template::apply_template_variables(template, &vars)
}

impl AcpAgentHandler {
    async fn execute_inner(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> WorkflowResult<NodeExecutionResult> {
        let manager = self.acp_manager.clone().ok_or_else(|| {
            WorkflowError::CoordinatorError(
                "ACP_AGENT node requires a wired ACP connection manager".to_string(),
            )
        })?;
        let config: AcpAgentNodeConfig = match &ctx.node_config {
            Some(raw) => serde_json::from_value(raw.clone()).map_err(|e| {
                WorkflowError::CoordinatorError(format!("invalid ACP_AGENT node config: {e}"))
            })?,
            None => {
                return Err(WorkflowError::CoordinatorError(
                    "ACP_AGENT node requires a config with at least 'agent'".to_string(),
                ));
            }
        };
        if config.agent.is_empty() {
            return Err(WorkflowError::CoordinatorError(
                "ACP_AGENT node config requires a non-empty 'agent'".to_string(),
            ));
        }

        let prompt = match &config.prompt {
            Some(template) => {
                let variables: HashMap<String, Value> = ctx
                    .variables
                    .iter()
                    .map(|item| (item.key().clone(), item.value().clone()))
                    .collect();
                render_prompt(template, &variables)
            }
            None => prompt_from_input(&ctx.input),
        };
        if prompt.is_empty() {
            return Err(WorkflowError::CoordinatorError(
                "ACP_AGENT node prompt is empty".to_string(),
            ));
        }

        let cwd = ctx
            .file_scope
            .as_ref()
            .and_then(|scope| scope.workdir.as_ref())
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

        // Build the tool host context from the node context so scope,
        // checkpoint, cancellation and approval wiring match local tools.
        let mut tool_ctx =
            wf_tools::executor::trait_def::ToolExecutionContext::new(ctx.execution_id.clone())
                .with_node_id(ctx.node_id.clone())
                .with_cancellation(ctx.cancellation.clone())
                .with_file_scope(ctx.file_scope.inner.clone())
                .with_acp_permission_decider(wf_execution_shared::acp_permission_decider(
                    ctx.tool_approval_options.clone(),
                    ctx.tool_approval_handler.clone(),
                ));
        if let Some(manager_cp) = &self.file_checkpoint {
            let closed = ctx.file_scope.as_ref().is_some_and(|s| !s.enabled);
            if !closed {
                let parent = ctx.parent_id().map(|id| id.to_string());
                match wf_checkpoint::CheckpointSession::new_with_scope(
                    manager_cp.clone(),
                    &ctx.execution_id.to_string(),
                    parent.as_deref(),
                    ctx.file_scope.inner.clone(),
                ) {
                    Ok(session) => tool_ctx = tool_ctx.with_checkpoint_session(Some(session)),
                    Err(e) => {
                        return Err(WorkflowError::CoordinatorError(format!(
                            "failed to build the file checkpoint session for ACP_AGENT node: {e}"
                        )));
                    }
                }
            }
        }

        let shell_config = ctx
            .tool_registry
            .as_ref()
            .and_then(|registry| registry.shell_config())
            .map(|config| (*config).clone())
            .unwrap_or_default();
        let sandbox = ctx
            .tool_registry
            .as_ref()
            .and_then(|registry| registry.sandbox());
        let host = Arc::new(wf_tools::acp::host::ToolAcpHost::new(
            tool_ctx,
            cwd.clone(),
            shell_config,
            sandbox,
        ));

        let mut config_options: Vec<AcpConfigOptionSelection> = config
            .config_options
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|(config_id, value)| AcpConfigOptionSelection { config_id, value })
            .collect();
        let _ = &mut config_options;

        let mcp_servers = resolve_mcp_declarations(&config.mcp_servers, ctx);

        // Forward mapped stream events onto the workflow event bus as
        // custom engine events so node observers see external progress.
        let (events_tx, mut events_rx) =
            tokio::sync::mpsc::unbounded_channel::<ExecutionStreamEvent>();
        let event_bus = ctx.event_bus.clone();
        let execution_id = ctx.execution_id.clone();
        let forwarder = if event_bus.is_some() {
            let bus = event_bus.clone().expect("checked above");
            Some(tokio::spawn(async move {
                while let Some(event) = events_rx.recv().await {
                    let kind = match &event {
                        ExecutionStreamEvent::LlmDelta { .. } => "llm_delta",
                        ExecutionStreamEvent::ReasoningDelta { .. } => "reasoning_delta",
                        ExecutionStreamEvent::ToolStart { .. } => "tool_start",
                        ExecutionStreamEvent::ToolEnd { .. } => "tool_end",
                        ExecutionStreamEvent::Usage { .. } => "usage",
                        ExecutionStreamEvent::SubAgentStarted { .. } => "subagent_started",
                        ExecutionStreamEvent::SubAgentProgress { .. } => "subagent_progress",
                        ExecutionStreamEvent::SubAgentEnded { .. } => "subagent_ended",
                        _ => "other",
                    };
                    let mut metadata = wf_types::Metadata::new();
                    metadata.insert(
                        "acp_event".to_string(),
                        serde_json::Value::String(kind.to_string()),
                    );
                    metadata.insert(
                        "event".to_string(),
                        serde_json::to_value(&event).unwrap_or(serde_json::Value::Null),
                    );
                    let _ = bus.publish(BaseEvent {
                        id: wf_common::generate_id(),
                        r#type: EventType::NodeCustomEvent,
                        timestamp: wf_common::now(),
                        event_name: Some("acp_agent.node_event".to_string()),
                        workflow_id: None,
                        execution_id: Some(execution_id.clone()),
                        agent_loop_id: None,
                        metadata: Some(metadata),
                    });
                }
            }))
        } else {
            None
        };

        let selection = match &config.session_id {
            Some(session_id) if config.load_session => AcpSessionSelection::Load {
                session_id: session_id.clone(),
            },
            Some(session_id) => AcpSessionSelection::Existing {
                session_id: session_id.clone(),
            },
            None => AcpSessionSelection::New,
        };
        let timeout = config
            .timeout_ms
            .map(Duration::from_millis)
            .or_else(|| ctx.parent_node_timeout_ms.map(Duration::from_millis));

        let prompt_result = manager
            .run_prompt(AcpPromptRequest {
                agent_id: config.agent.clone(),
                cwd,
                session: selection,
                content: vec![AcpContentBlock::Text { text: prompt }],
                host,
                events: Some(events_tx),
                cancellation: ctx.cancellation.clone(),
                timeout,
                system_prompt: None,
                mode: config.mode.clone(),
                config_options,
                mcp_servers,
            })
            .await;

        if let Some(handle) = forwarder {
            let _ = handle.await;
        }

        let outcome = match prompt_result {
            Ok(outcome) if outcome.stop_reason == "end_turn" => outcome,
            Ok(outcome) => {
                let category = if outcome.stop_reason == "cancelled" {
                    NodeErrorCategory::CancelledInterrupted
                } else {
                    NodeErrorCategory::BusinessFailure
                };
                return Err(WorkflowError::NodeFailure {
                    node_id: ctx.node_id.clone(),
                    category,
                    detail: format!(
                        "ACP_AGENT node for agent '{}' stopped with reason '{}'",
                        config.agent, outcome.stop_reason
                    ),
                    failure_source: NodeFailureSource::Handler,
                });
            }
            Err(wf_acp::AcpError::Cancelled(message)) => {
                return Err(WorkflowError::NodeFailure {
                    node_id: ctx.node_id.clone(),
                    category: NodeErrorCategory::CancelledInterrupted,
                    detail: format!("ACP_AGENT node cancelled: {message}"),
                    failure_source: NodeFailureSource::Handler,
                });
            }
            Err(wf_acp::AcpError::Timeout(message)) => {
                return Err(WorkflowError::NodeFailure {
                    node_id: ctx.node_id.clone(),
                    category: NodeErrorCategory::TransportTimeout,
                    detail: format!("ACP_AGENT node timed out: {message}"),
                    failure_source: NodeFailureSource::Handler,
                });
            }
            Err(error) => {
                return Err(WorkflowError::NodeFailure {
                    node_id: ctx.node_id.clone(),
                    category: NodeErrorCategory::BusinessFailure,
                    detail: format!("ACP_AGENT node failed: {error}"),
                    failure_source: NodeFailureSource::Handler,
                });
            }
        };

        let output = serde_json::json!({
            "text": outcome.text,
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
            "current_mode": outcome.current_mode,
            "modes": outcome.modes,
            "config_options": outcome.config_options,
            "raw_updates": outcome.raw_updates,
            "raw_updates_truncated": outcome.raw_updates_truncated,
            "capability_gaps": outcome.capability_gaps,
        });
        let mut result = NodeExecutionResult::simple(output);
        result.insert_metadata("acp_session_id", Value::String(outcome.session_id.clone()));
        result.insert_metadata("acp_agent", Value::String(config.agent.clone()));
        result.insert_metadata(
            "acp_stop_reason",
            Value::String(outcome.stop_reason.clone()),
        );
        if !outcome.capability_gaps.is_empty() {
            result.insert_metadata(
                "acp_capability_gaps",
                serde_json::json!(outcome.capability_gaps),
            );
        }
        Ok(result)
    }
}

fn resolve_mcp_declarations(names: &[String], ctx: &NodeExecutionContext) -> Vec<AcpMcpServerDecl> {
    if names.is_empty() {
        return Vec::new();
    }
    let Some(registry) = &ctx.tool_registry else {
        tracing::warn!(
            requested = ?names,
            "ACP_AGENT mcp_servers requested but no tool registry is available"
        );
        return Vec::new();
    };
    let Some(manager) = registry.mcp_manager() else {
        tracing::warn!(
            requested = ?names,
            "ACP_AGENT mcp_servers requested but no MCP manager is wired"
        );
        return Vec::new();
    };
    let mut declarations = Vec::new();
    for name in names {
        let Some(entry) = manager.registry().get(name) else {
            tracing::warn!(server = %name, "ACP_AGENT mcp_servers entry names an unknown MCP server");
            continue;
        };
        match entry.config {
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
