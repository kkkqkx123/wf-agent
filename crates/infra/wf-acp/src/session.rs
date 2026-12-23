//! Session and prompt driving on top of a managed connection: new, load
//! and existing-session selection, content-block capability gating, mode
//! and config-option application, cancellation, and turn outcome folding.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use agent_client_protocol::v1::schema as v1;
use wf_types::events::ExecutionStreamEvent;
use wf_types::tool::acp_connection::{
    AcpConfigOptionInfo, AcpConfigValue, AcpContentBlock, AcpMcpServerDecl, AcpSessionModeInfo,
    AcpToolCallInfo, AcpUsageInfo,
};

use crate::capabilities::{config_options_from, current_mode_from_state, modes_from_state};
use crate::error::{AcpError, AcpResult};
use crate::host::AcpHost;
use crate::mapping::TurnFold;
use std::sync::Arc;

/// How a prompt turn reaches its ACP session.
#[derive(Debug, Clone, PartialEq)]
pub enum AcpSessionSelection {
    /// Create a fresh session for this turn.
    New,
    /// Continue a session id already routed on this connection (or known
    /// to the agent from an earlier turn on the same connection).
    Existing { session_id: String },
    /// Restore a saved session via session/load, replaying its history
    /// into the outcome before the prompt runs.
    Load { session_id: String },
}

/// One config option selection in a prompt request.
#[derive(Debug, Clone, PartialEq)]
pub struct AcpConfigOptionSelection {
    pub config_id: String,
    pub value: AcpConfigValue,
}

/// A single prompt turn request.
pub struct AcpPromptRequest {
    pub agent_id: String,
    pub cwd: PathBuf,
    pub session: AcpSessionSelection,
    pub content: Vec<AcpContentBlock>,
    pub host: Arc<dyn AcpHost>,
    /// Live event sink for mapped stream events; absent means outcomes
    /// only (the fold still accumulates).
    pub events: Option<mpsc::UnboundedSender<ExecutionStreamEvent>>,
    pub cancellation: Option<CancellationToken>,
    /// Turn timeout; absent means no turn-level deadline beyond the
    /// caller's own cancellation.
    pub timeout: Option<Duration>,
    /// Client system prompt text, sent only when the agent advertised
    /// support (append mode).
    pub system_prompt: Option<String>,
    /// Mode to select for the session; absent keeps the agent's current
    /// mode (entry default_mode is applied by the caller layer).
    pub mode: Option<String>,
    /// Explicit config option selections; entry defaults fill the rest.
    pub config_options: Vec<AcpConfigOptionSelection>,
    /// MCP servers declared to the agent for new/loaded sessions.
    pub mcp_servers: Vec<AcpMcpServerDecl>,
}

/// Terminal outcome of one prompt turn.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AcpPromptOutcome {
    pub session_id: String,
    /// Wire stop-reason word: end_turn, max_tokens, max_turn_requests,
    /// refusal, cancelled.
    pub stop_reason: String,
    pub text: String,
    pub thought_text: String,
    /// Folded history text when the turn loaded a saved session; empty
    /// for new/existing turns.
    pub history_text: String,
    pub tools: Vec<AcpToolCallInfo>,
    pub usage: Option<AcpUsageInfo>,
    pub modes: Vec<AcpSessionModeInfo>,
    pub current_mode: Option<String>,
    pub config_options: Vec<AcpConfigOptionInfo>,
    pub raw_updates: Vec<serde_json::Value>,
}

fn fold_lock(fold: &Arc<std::sync::Mutex<TurnFold>>) -> std::sync::MutexGuard<'_, TurnFold> {
    match fold.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn stop_reason_word(reason: &v1::StopReason) -> String {
    match reason {
        v1::StopReason::EndTurn => "end_turn".to_string(),
        v1::StopReason::MaxTokens => "max_tokens".to_string(),
        v1::StopReason::MaxTurnRequests => "max_turn_requests".to_string(),
        v1::StopReason::Refusal => "refusal".to_string(),
        v1::StopReason::Cancelled => "cancelled".to_string(),
        _ => "unknown".to_string(),
    }
}

fn check_content_gates(
    blocks: &[AcpContentBlock],
    snapshot: &wf_types::tool::acp_connection::AcpCapabilitySnapshot,
) -> AcpResult<()> {
    for block in blocks {
        match block {
            AcpContentBlock::Image { .. } if !snapshot.prompt.image => {
                return Err(AcpError::CapabilityUnavailable(
                    "agent does not advertise prompt image support".to_string(),
                ));
            }
            AcpContentBlock::Audio { .. } if !snapshot.prompt.audio => {
                return Err(AcpError::CapabilityUnavailable(
                    "agent does not advertise prompt audio support".to_string(),
                ));
            }
            AcpContentBlock::ResourceText { .. } if !snapshot.prompt.embedded_context => {
                return Err(AcpError::CapabilityUnavailable(
                    "agent does not advertise embedded prompt context support".to_string(),
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

fn to_wire_block(block: &AcpContentBlock) -> v1::ContentBlock {
    match block {
        AcpContentBlock::Text { text } => {
            v1::ContentBlock::Text(v1::TextContent::new(text.clone()))
        }
        AcpContentBlock::Image {
            data,
            mime_type,
            uri,
        } => v1::ContentBlock::Image(
            v1::ImageContent::new(data.clone(), mime_type.clone()).uri(uri.clone()),
        ),
        AcpContentBlock::Audio { data, mime_type } => {
            v1::ContentBlock::Audio(v1::AudioContent::new(data.clone(), mime_type.clone()))
        }
        AcpContentBlock::ResourceLink {
            uri,
            name,
            description,
            mime_type,
        } => {
            let mut link = v1::ResourceLink::new(name.clone(), uri.clone());
            if let Some(description) = description {
                link = link.description(description.clone());
            }
            if let Some(mime_type) = mime_type {
                link = link.mime_type(mime_type.clone());
            }
            v1::ContentBlock::ResourceLink(link)
        }
        AcpContentBlock::ResourceText {
            text,
            uri,
            mime_type,
        } => {
            let mut resource =
                v1::TextResourceContents::new(text.clone(), uri.clone().unwrap_or_default());
            if let Some(mime_type) = mime_type {
                resource = resource.mime_type(mime_type.clone());
            }
            v1::ContentBlock::Resource(v1::EmbeddedResource::new(
                v1::EmbeddedResourceResource::TextResourceContents(resource),
            ))
        }
    }
}

fn to_initial_option(selection: &AcpConfigOptionSelection) -> v1::InitialSessionConfigOption {
    let value = match &selection.value {
        AcpConfigValue::Bool(flag) => v1::SessionConfigOptionValue::boolean(*flag),
        AcpConfigValue::Id(id) => {
            v1::SessionConfigOptionValue::value_id(v1::SessionConfigValueId::new(id.clone()))
        }
    };
    v1::InitialSessionConfigOption::new(selection.config_id.clone(), value)
}

fn merged_config_options(
    defaults: &HashMap<String, AcpConfigValue>,
    explicit: &[AcpConfigOptionSelection],
) -> Vec<AcpConfigOptionSelection> {
    let mut merged: Vec<AcpConfigOptionSelection> = defaults
        .iter()
        .map(|(config_id, value)| AcpConfigOptionSelection {
            config_id: config_id.clone(),
            value: value.clone(),
        })
        .collect();
    for selection in explicit {
        if let Some(existing) = merged
            .iter_mut()
            .find(|item| item.config_id == selection.config_id)
        {
            existing.value = selection.value.clone();
        } else {
            merged.push(selection.clone());
        }
    }
    merged
}

fn to_wire_mcp_server(decl: &AcpMcpServerDecl) -> v1::McpServer {
    match decl {
        AcpMcpServerDecl::Stdio {
            name,
            command,
            args,
            env,
        } => {
            let mut server = v1::McpServerStdio::new(name.clone(), command.clone());
            if let Some(args) = args {
                server = server.args(args.clone());
            }
            if let Some(env) = env {
                server = server.env(
                    env.iter()
                        .map(|(key, value)| v1::EnvVariable::new(key.clone(), value.clone()))
                        .collect(),
                );
            }
            v1::McpServer::Stdio(server)
        }
        AcpMcpServerDecl::Http { name, url, headers } => {
            let mut server = v1::McpServerHttp::new(name.clone(), url.clone());
            if let Some(headers) = headers {
                server = server.headers(
                    headers
                        .iter()
                        .map(|(key, value)| {
                            let text = match value {
                                serde_json::Value::String(text) => text.clone(),
                                other => other.to_string(),
                            };
                            v1::HttpHeader::new(key.clone(), text)
                        })
                        .collect(),
                );
            }
            v1::McpServer::Http(server)
        }
    }
}

impl crate::connection::AcpConnectionManager {
    /// Run one prompt turn against the named agent.
    pub async fn run_prompt(&self, request: AcpPromptRequest) -> AcpResult<AcpPromptOutcome> {
        let config = self
            .config(&request.agent_id)
            .ok_or_else(|| AcpError::NotConfigured(request.agent_id.clone()))?;
        if config.is_disabled() {
            return Err(AcpError::Disabled(request.agent_id.clone()));
        }
        self.disconnect_idle().await;
        let cx = self.ensure_connected(&request.agent_id).await?;
        let snapshot = self.snapshot(&request.agent_id).ok_or_else(|| {
            AcpError::Connection(format!(
                "ACP agent '{}' has no capability snapshot after connect",
                request.agent_id
            ))
        })?;
        check_content_gates(&request.content, &snapshot)?;

        let runtime = self.runtime(&request.agent_id)?;
        let defaults = config
            .base()
            .default_config_options
            .clone()
            .unwrap_or_default();
        let selections = merged_config_options(&defaults, &request.config_options);
        let initial_options: Vec<v1::InitialSessionConfigOption> =
            selections.iter().map(to_initial_option).collect();
        let wire_mcp: Vec<v1::McpServer> =
            request.mcp_servers.iter().map(to_wire_mcp_server).collect();

        let system_prompt = match &request.system_prompt {
            Some(text) if !text.is_empty() => {
                if !snapshot.session_system_prompt_append {
                    return Err(AcpError::CapabilityUnavailable(
                        "agent does not advertise session system prompt support".to_string(),
                    ));
                }
                Some(v1::SystemPrompt::new(vec![v1::ContentBlock::Text(
                    v1::TextContent::new(text.clone()),
                )]))
            }
            _ => None,
        };

        let mut history_text = String::new();
        let mut modes: Vec<AcpSessionModeInfo> = Vec::new();
        let mut current_mode: Option<String> = None;
        let mut config_options: Vec<AcpConfigOptionInfo> = Vec::new();

        let session_id: String = match &request.session {
            AcpSessionSelection::New => {
                let mut new_request = v1::NewSessionRequest::new(request.cwd.clone());
                if !wire_mcp.is_empty() {
                    new_request = new_request.mcp_servers(wire_mcp.clone());
                }
                if !initial_options.is_empty() {
                    new_request = new_request.config_options(initial_options.clone());
                }
                if let Some(prompt) = &system_prompt {
                    new_request = new_request.system_prompt(prompt.clone());
                }
                let response = cx
                    .send_request(new_request)
                    .block_task()
                    .await
                    .map_err(AcpError::from)?;
                modes = modes_from_state(&response.modes);
                current_mode = current_mode_from_state(&response.modes);
                config_options = config_options_from(&response.config_options);
                response.session_id.0.to_string()
            }
            AcpSessionSelection::Load { session_id } => {
                if !snapshot.supports_load_session {
                    return Err(AcpError::CapabilityUnavailable(format!(
                        "agent '{}' does not advertise loadSession support",
                        request.agent_id
                    )));
                }
                // Register the route before the request so replay updates
                // fold into the turn accumulator instead of being dropped.
                let route = runtime
                    .register_route(
                        session_id.clone(),
                        request.host.clone(),
                        request.events.clone(),
                    )
                    .await;
                fold_lock(&route.fold).reset();
                *lock_token(&route.turn_cancel) = CancellationToken::new();
                let mut load_request =
                    v1::LoadSessionRequest::new(session_id.clone(), request.cwd.clone());
                if !wire_mcp.is_empty() {
                    load_request = load_request.mcp_servers(wire_mcp.clone());
                }
                if !initial_options.is_empty() {
                    load_request = load_request.config_options(initial_options.clone());
                }
                if let Some(prompt) = &system_prompt {
                    load_request = load_request.system_prompt(prompt.clone());
                }
                let response = cx
                    .send_request(load_request)
                    .block_task()
                    .await
                    .map_err(AcpError::from)?;
                modes = modes_from_state(&response.modes);
                current_mode = current_mode_from_state(&response.modes);
                config_options = config_options_from(&response.config_options);
                let fold = fold_lock(&route.fold);
                history_text = fold.user_text.clone();
                if !fold.text.is_empty() {
                    if !history_text.is_empty() {
                        history_text.push('\n');
                    }
                    history_text.push_str(&fold.text);
                }
                drop(fold);
                fold_lock(&route.fold).reset();
                session_id.clone()
            }
            AcpSessionSelection::Existing { session_id } => session_id.clone(),
        };

        let route = runtime
            .register_route(
                session_id.clone(),
                request.host.clone(),
                request.events.clone(),
            )
            .await;
        let _prompt_guard = route.prompt_lock.lock().await;
        fold_lock(&route.fold).reset();
        let turn_cancel = CancellationToken::new();
        *lock_token(&route.turn_cancel) = turn_cancel.clone();

        // Apply a requested mode (explicit, else the entry default) when
        // it differs from the mode the agent applied at setup.
        let desired_mode = request
            .mode
            .clone()
            .or_else(|| config.base().default_mode.clone());
        if let Some(mode_id) = desired_mode {
            if current_mode.as_deref() != Some(mode_id.as_str()) {
                cx.send_request(v1::SetSessionModeRequest::new(
                    v1::SessionId::new(session_id.clone()),
                    v1::SessionModeId::new(mode_id.clone()),
                ))
                .block_task()
                .await
                .map_err(AcpError::from)?;
                current_mode = Some(mode_id);
            }
        }

        let blocks: Vec<v1::ContentBlock> = request.content.iter().map(to_wire_block).collect();
        let prompt_request = v1::PromptRequest::new(session_id.clone(), blocks);
        let prompt_future = cx.send_request(prompt_request).block_task();
        let cancel_token = request.cancellation.clone();
        let timeout = request.timeout;

        let outcome_result: Result<v1::PromptResponse, AcpError> = tokio::select! {
            biased;
            result = prompt_future => result.map_err(AcpError::from),
            _ = pending_until_cancelled(&cancel_token) => {
                turn_cancel.cancel();
                let _ = cx.send_notification(v1::CancelNotification::new(session_id.clone()));
                Err(AcpError::Cancelled(format!(
                    "prompt turn cancelled for agent '{}'",
                    request.agent_id
                )))
            }
            _ = pending_for_timeout(timeout) => {
                turn_cancel.cancel();
                let _ = cx.send_notification(v1::CancelNotification::new(session_id.clone()));
                Err(AcpError::Timeout(format!(
                    "prompt turn for agent '{}' exceeded its deadline",
                    request.agent_id
                )))
            }
        };

        self.touch(&request.agent_id);
        // The turn's event sender belongs to this prompt call; releasing
        // it closes the caller's forwarding channel deterministically.
        {
            let mut events = match route.events.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            *events = None;
        }
        let fold = fold_lock(&route.fold);
        let stop_reason = match &outcome_result {
            Ok(response) => stop_reason_word(&response.stop_reason),
            Err(AcpError::Cancelled(_)) => "cancelled".to_string(),
            Err(error) => return Err(clone_error(error)),
        };
        Ok(AcpPromptOutcome {
            session_id: session_id.clone(),
            stop_reason,
            text: fold.text.clone(),
            thought_text: fold.thought_text.clone(),
            history_text,
            tools: fold.tool_calls(),
            usage: fold.usage.clone(),
            modes,
            current_mode,
            config_options,
            raw_updates: fold.raw_updates.clone(),
        })
    }

    /// Authenticate against the named agent with one advertised method.
    pub async fn authenticate(&self, agent_id: &str, method_id: &str) -> AcpResult<()> {
        let cx = self.ensure_connected(agent_id).await?;
        cx.send_request(v1::AuthenticateRequest::new(v1::AuthMethodId::new(
            method_id.to_string(),
        )))
        .block_task()
        .await
        .map_err(AcpError::from)?;
        Ok(())
    }

    /// Switch the mode of a routed session.
    pub async fn set_session_mode(
        &self,
        agent_id: &str,
        session_id: &str,
        mode_id: &str,
    ) -> AcpResult<()> {
        let cx = self.ensure_connected(agent_id).await?;
        cx.send_request(v1::SetSessionModeRequest::new(
            v1::SessionId::new(session_id.to_string()),
            v1::SessionModeId::new(mode_id.to_string()),
        ))
        .block_task()
        .await
        .map_err(AcpError::from)?;
        Ok(())
    }

    /// Set one session config option on a routed session.
    pub async fn set_session_config_option(
        &self,
        agent_id: &str,
        session_id: &str,
        config_id: &str,
        value: &AcpConfigValue,
    ) -> AcpResult<()> {
        let cx = self.ensure_connected(agent_id).await?;
        let wire_value = match value {
            AcpConfigValue::Bool(flag) => v1::SessionConfigOptionValue::boolean(*flag),
            AcpConfigValue::Id(id) => {
                v1::SessionConfigOptionValue::value_id(v1::SessionConfigValueId::new(id.clone()))
            }
        };
        cx.send_request(v1::SetSessionConfigOptionRequest::new(
            v1::SessionId::new(session_id.to_string()),
            v1::SessionConfigId::new(config_id.to_string()),
            wire_value,
        ))
        .block_task()
        .await
        .map_err(AcpError::from)?;
        Ok(())
    }
}

fn lock_token(
    mutex: &std::sync::Mutex<CancellationToken>,
) -> std::sync::MutexGuard<'_, CancellationToken> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn clone_error(error: &AcpError) -> AcpError {
    match error {
        AcpError::NotConfigured(id) => AcpError::NotConfigured(id.clone()),
        AcpError::Disabled(id) => AcpError::Disabled(id.clone()),
        AcpError::Timeout(message) => AcpError::Timeout(message.clone()),
        AcpError::Cancelled(message) => AcpError::Cancelled(message.clone()),
        AcpError::CapabilityUnavailable(message) => {
            AcpError::CapabilityUnavailable(message.clone())
        }
        AcpError::Protocol(message) => AcpError::Protocol(message.clone()),
        AcpError::Connection(message) => AcpError::Connection(message.clone()),
        AcpError::Host(message) => AcpError::Host(message.clone()),
    }
}

async fn pending_until_cancelled(token: &Option<CancellationToken>) {
    match token {
        Some(token) => token.cancelled().await,
        None => futures::future::pending::<()>().await,
    }
}

async fn pending_for_timeout(timeout: Option<Duration>) {
    match timeout {
        Some(duration) => tokio::time::sleep(duration).await,
        None => futures::future::pending::<()>().await,
    }
}
