//! Session and prompt driving on top of a managed connection: new, load
//! and existing-session selection, content-block capability gating, mode
//! and config-option application, cancellation, and turn outcome folding.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use agent_client_protocol::v1::schema as v1;
use wf_types::events::ExecutionStreamEvent;
use wf_types::tool::acp_connection::{
    AcpCapabilitySnapshot, AcpConfigOptionInfo, AcpConfigValue, AcpContentBlock, AcpMcpServerDecl,
    AcpSessionModeInfo, AcpToolCallInfo, AcpUsageInfo,
};

use crate::capabilities::{config_options_from, current_mode_from_state, modes_from_state};
use crate::connection::{ConnectionRuntime, SessionRoute, SessionState, TurnBinding};
use crate::error::{AcpError, AcpResult};
use crate::host::AcpHost;
use crate::mapping::TurnFold;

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

impl AcpPromptRequest {
    /// One text-only prompt turn with every optional surface at its
    /// neutral default; callers set the fields their posture needs
    /// (events, cancellation, timeout, mode, config options, MCP).
    pub fn text_turn(
        agent_id: impl Into<String>,
        cwd: PathBuf,
        session: AcpSessionSelection,
        prompt: impl Into<String>,
        host: Arc<dyn AcpHost>,
    ) -> Self {
        Self {
            agent_id: agent_id.into(),
            cwd,
            session,
            content: vec![AcpContentBlock::Text {
                text: prompt.into(),
            }],
            host,
            events: None,
            cancellation: None,
            timeout: None,
            system_prompt: None,
            mode: None,
            config_options: Vec::new(),
            mcp_servers: Vec::new(),
        }
    }
}

/// Terminal outcome of one prompt turn.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AcpPromptOutcome {
    pub session_id: String,
    /// Wire stop-reason word: end_turn, max_tokens, max_turn_requests,
    /// refusal. A cancelled turn is returned as an error instead.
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
    pub session_title: Option<String>,
    pub config_options: Vec<AcpConfigOptionInfo>,
    pub raw_updates: Vec<serde_json::Value>,
    /// True when the raw update trace hit its retention ceiling.
    pub raw_updates_truncated: bool,
    /// Request surfaces that were skipped or refused because the agent did
    /// not advertise the capability.
    pub capability_gaps: Vec<String>,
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
    snapshot: &AcpCapabilitySnapshot,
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
            AcpContentBlock::ResourceLink { .. } | AcpContentBlock::ResourceText { .. }
                if !snapshot.prompt.embedded_context =>
            {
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

fn to_wire_option_value(value: &AcpConfigValue) -> v1::SessionConfigOptionValue {
    match value {
        AcpConfigValue::Bool(flag) => v1::SessionConfigOptionValue::boolean(*flag),
        AcpConfigValue::Id(id) => {
            v1::SessionConfigOptionValue::value_id(v1::SessionConfigValueId::new(id.clone()))
        }
    }
}

fn to_initial_option(selection: &AcpConfigOptionSelection) -> v1::InitialSessionConfigOption {
    v1::InitialSessionConfigOption::new(
        selection.config_id.clone(),
        to_wire_option_value(&selection.value),
    )
}

/// Entry-level option layers in ascending precedence: configured defaults
/// first, then the operator favorites, so call-site selections win last.
fn layered_config_defaults(
    base: &wf_types::tool::acp_connection::AcpServerConfigBase,
) -> HashMap<String, AcpConfigValue> {
    let mut layered = base.default_config_options.clone().unwrap_or_default();
    if let Some(favorites) = &base.favorite_config_option_values {
        for (config_id, value) in favorites {
            layered.insert(config_id.clone(), value.clone());
        }
    }
    layered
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

/// Owns one turn's route reference, serial prompt lock, and binding. Drop
/// clears only this turn's binding and releases the route reference.
struct TurnLease {
    runtime: Arc<ConnectionRuntime>,
    session_id: String,
    route: Arc<SessionRoute>,
    binding: Arc<TurnBinding>,
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl TurnLease {
    async fn acquire(
        runtime: Arc<ConnectionRuntime>,
        session_id: &str,
        host: Arc<dyn AcpHost>,
        events: Option<mpsc::UnboundedSender<ExecutionStreamEvent>>,
        cancel: CancellationToken,
        wait_cancel: &Option<CancellationToken>,
    ) -> AcpResult<Self> {
        let route = runtime.acquire_route(session_id);
        let guard = tokio::select! {
            biased;
            _ = pending_until_cancelled(wait_cancel) => {
                runtime.release_route(session_id, &route);
                return Err(AcpError::cancelled(
                    format!("ACP session '{session_id}' queue wait cancelled before its turn started"),
                    Some(session_id.to_string()),
                ));
            }
            guard = route.prompt_lock.clone().lock_owned() => guard,
        };
        if route.is_closed() {
            drop(guard);
            runtime.release_route(session_id, &route);
            return Err(AcpError::cancelled(
                format!("ACP session route '{session_id}' closed while waiting for its turn lock"),
                Some(session_id.to_string()),
            ));
        }
        let binding = Arc::new(TurnBinding {
            host,
            events,
            fold: Arc::new(std::sync::Mutex::new(TurnFold::default())),
            cancel,
        });
        route.set_binding(binding.clone());
        Ok(Self {
            runtime,
            session_id: session_id.to_string(),
            route,
            binding,
            guard: Some(guard),
        })
    }

    fn fold(&self) -> &Arc<std::sync::Mutex<TurnFold>> {
        &self.binding.fold
    }
}

impl Drop for TurnLease {
    fn drop(&mut self) {
        self.route.clear_binding(&self.binding);
        drop(self.guard.take());
        self.runtime.release_route(&self.session_id, &self.route);
    }
}

fn state_from_negotiated(
    modes: &[AcpSessionModeInfo],
    current_mode: &Option<String>,
    config_options: &[AcpConfigOptionInfo],
    selections: &[AcpConfigOptionSelection],
    title: Option<String>,
) -> SessionState {
    let mut applied_configs = HashMap::new();
    for selection in selections {
        applied_configs.insert(selection.config_id.clone(), selection.value.clone());
    }
    SessionState {
        known: true,
        modes: modes.to_vec(),
        current_mode: current_mode.clone(),
        config_options: config_options.to_vec(),
        applied_configs,
        title,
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
        // Mark the entry active before idle sweeping so its own long turn
        // cannot be torn down by another agent's request.
        let _turn_guard = self.begin_turn(&request.agent_id)?;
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
        let defaults = layered_config_defaults(config.base());
        let selections = merged_config_options(&defaults, &request.config_options);
        if !selections.is_empty() && !snapshot.session_options {
            return Err(AcpError::CapabilityUnavailable(format!(
                "agent '{}' does not advertise session config options support",
                request.agent_id
            )));
        }
        let initial_options: Vec<v1::InitialSessionConfigOption> =
            selections.iter().map(to_initial_option).collect();

        let mut capability_gaps: Vec<String> = Vec::new();
        let mut wire_mcp: Vec<v1::McpServer> = Vec::new();
        for decl in &request.mcp_servers {
            match decl {
                AcpMcpServerDecl::Http { name, .. } if !snapshot.mcp_http => {
                    let gap = format!(
                        "mcp server '{name}' (http) skipped: agent '{}' does not advertise mcp http support",
                        request.agent_id
                    );
                    tracing::warn!(agent = %request.agent_id, "{gap}");
                    capability_gaps.push(gap);
                }
                _ => wire_mcp.push(to_wire_mcp_server(decl)),
            }
        }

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
        let session_id: String;
        let lease: TurnLease;
        let turn_cancel = CancellationToken::new();

        match &request.session {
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
                let modes = modes_from_state(&response.modes);
                let current_mode = current_mode_from_state(&response.modes);
                let config_options = config_options_from(&response.config_options);
                session_id = response.session_id.0.to_string();
                lease = TurnLease::acquire(
                    runtime,
                    &session_id,
                    request.host.clone(),
                    request.events.clone(),
                    turn_cancel.clone(),
                    &request.cancellation,
                )
                .await?;
                lease.route.set_session_state(state_from_negotiated(
                    &modes,
                    &current_mode,
                    &config_options,
                    &selections,
                    None,
                ));
            }
            AcpSessionSelection::Load {
                session_id: requested_id,
            } => {
                if !snapshot.supports_load_session {
                    return Err(AcpError::CapabilityUnavailable(format!(
                        "agent '{}' does not advertise loadSession support",
                        request.agent_id
                    )));
                }
                // Bind the turn before the request so replay updates fold
                // into this turn's accumulator instead of being dropped.
                lease = TurnLease::acquire(
                    runtime,
                    requested_id,
                    request.host.clone(),
                    request.events.clone(),
                    turn_cancel.clone(),
                    &request.cancellation,
                )
                .await?;
                let mut load_request =
                    v1::LoadSessionRequest::new(requested_id.clone(), request.cwd.clone());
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
                let modes = modes_from_state(&response.modes);
                let current_mode = current_mode_from_state(&response.modes);
                let config_options = config_options_from(&response.config_options);
                {
                    let fold = fold_lock(lease.fold());
                    history_text = fold.user_text.clone();
                    if !fold.text.is_empty() {
                        if !history_text.is_empty() {
                            history_text.push('\n');
                        }
                        history_text.push_str(&fold.text);
                    }
                }
                fold_lock(lease.fold()).reset();
                // Preserve a title learned from replay updates; the load
                // response itself carries no title field.
                let replayed_title = lease.route.session_state().title;
                lease.route.set_session_state(state_from_negotiated(
                    &modes,
                    &current_mode,
                    &config_options,
                    &selections,
                    replayed_title,
                ));
                session_id = requested_id.clone();
            }
            AcpSessionSelection::Existing {
                session_id: requested_id,
            } => {
                lease = TurnLease::acquire(
                    runtime,
                    requested_id,
                    request.host.clone(),
                    request.events.clone(),
                    turn_cancel.clone(),
                    &request.cancellation,
                )
                .await?;
                if !wire_mcp.is_empty() {
                    capability_gaps.push(format!(
                        "mcp servers skipped for existing session '{requested_id}': declarations attach at session creation or load only"
                    ));
                }
                session_id = requested_id.clone();
            }
        }

        // Apply a requested mode only when the target differs from the
        // session's known current mode and the agent offers it.
        let desired_mode = request
            .mode
            .clone()
            .or_else(|| config.base().default_mode.clone());
        let explicit_mode = request.mode.is_some();
        if let Some(mode_id) = desired_mode {
            let state = lease.route.session_state();
            if state.current_mode.as_deref() != Some(mode_id.as_str()) {
                let offered = if !state.known {
                    None
                } else {
                    Some(state.modes.iter().any(|mode| mode.id == mode_id))
                };
                match offered {
                    Some(false) => {
                        if explicit_mode {
                            return Err(AcpError::CapabilityUnavailable(format!(
                                "agent '{}' does not offer session mode '{mode_id}'",
                                request.agent_id
                            )));
                        }
                        tracing::warn!(
                            agent = %request.agent_id,
                            mode = %mode_id,
                            "configured default mode is not offered by the agent; skipped"
                        );
                        capability_gaps.push(format!(
                            "default session mode '{mode_id}' skipped: agent '{}' does not offer it",
                            request.agent_id
                        ));
                    }
                    _ => {
                        match cx
                            .send_request(v1::SetSessionModeRequest::new(
                                v1::SessionId::new(session_id.clone()),
                                v1::SessionModeId::new(mode_id.clone()),
                            ))
                            .block_task()
                            .await
                        {
                            Ok(_) => {
                                lease.route.update_session_state(|state| {
                                    state.current_mode = Some(mode_id.clone());
                                });
                            }
                            Err(error) => {
                                if explicit_mode {
                                    return Err(AcpError::CapabilityUnavailable(format!(
                                        "failed to apply session mode '{mode_id}': {error}"
                                    )));
                                }
                                tracing::warn!(
                                    agent = %request.agent_id,
                                    mode = %mode_id,
                                    error = %error,
                                    "configured default mode could not be applied; skipped"
                                );
                                capability_gaps.push(format!(
                                    "default session mode '{mode_id}' skipped: {error}"
                                ));
                            }
                        }
                    }
                }
            }
        }

        // Existing sessions receive explicit/default config selections via
        // SetSessionConfigOption; selections already applied to the session
        // are skipped instead of re-sent every turn.
        for selection in &selections {
            let explicit = request
                .config_options
                .iter()
                .any(|item| item.config_id == selection.config_id);
            let state = lease.route.session_state();
            if state.applied_configs.get(&selection.config_id) == Some(&selection.value) {
                continue;
            }
            if state.known
                && !state.config_options.is_empty()
                && !state
                    .config_options
                    .iter()
                    .any(|option| option.id == selection.config_id)
                && explicit
            {
                return Err(AcpError::CapabilityUnavailable(format!(
                    "agent '{}' does not offer session config option '{}'",
                    request.agent_id, selection.config_id
                )));
            }
            match cx
                .send_request(v1::SetSessionConfigOptionRequest::new(
                    v1::SessionId::new(session_id.clone()),
                    v1::SessionConfigId::new(selection.config_id.clone()),
                    to_wire_option_value(&selection.value),
                ))
                .block_task()
                .await
            {
                Ok(_) => {
                    lease.route.update_session_state(|state| {
                        state
                            .applied_configs
                            .insert(selection.config_id.clone(), selection.value.clone());
                    });
                }
                Err(error) => {
                    if explicit {
                        return Err(AcpError::CapabilityUnavailable(format!(
                            "failed to set session config option '{}': {error}",
                            selection.config_id
                        )));
                    }
                    tracing::warn!(
                        agent = %request.agent_id,
                        config_id = %selection.config_id,
                        error = %error,
                        "configured default session option could not be applied; skipped"
                    );
                    capability_gaps.push(format!(
                        "default session config option '{}' skipped: {error}",
                        selection.config_id
                    ));
                }
            }
        }

        let blocks: Vec<v1::ContentBlock> = request.content.iter().map(to_wire_block).collect();
        let prompt_request = v1::PromptRequest::new(session_id.clone(), blocks);
        let prompt_future = cx.send_request(prompt_request).block_task();
        let cancel_token = request.cancellation.clone();
        let timeout = request.timeout;
        let route_cancel = turn_cancel.clone();

        let outcome_result: Result<v1::PromptResponse, AcpError> = tokio::select! {
            biased;
            result = prompt_future => result.map_err(AcpError::from),
            _ = pending_until_cancelled(&cancel_token) => {
                turn_cancel.cancel();
                let _ = cx.send_notification(v1::CancelNotification::new(session_id.clone()));
                Err(AcpError::cancelled(
                    format!("prompt turn cancelled for agent '{}'", request.agent_id),
                    Some(session_id.clone()),
                ))
            }
            _ = pending_for_timeout(timeout) => {
                turn_cancel.cancel();
                let _ = cx.send_notification(v1::CancelNotification::new(session_id.clone()));
                Err(AcpError::timeout(
                    format!(
                        "prompt turn for agent '{}' exceeded its deadline",
                        request.agent_id
                    ),
                    Some(session_id.clone()),
                ))
            }
            _ = route_cancel.cancelled() => {
                Err(AcpError::cancelled(
                    format!(
                        "prompt turn for agent '{}' interrupted because its connection route closed",
                        request.agent_id
                    ),
                    Some(session_id.clone()),
                ))
            }
        };

        let wire_stop = match &outcome_result {
            Ok(response) => Some(stop_reason_word(&response.stop_reason)),
            Err(_) => None,
        };
        let cancelled = matches!(&outcome_result, Err(AcpError::Cancelled { .. }))
            || wire_stop.as_deref() == Some("cancelled");
        let mut final_events = Vec::new();
        {
            let mut fold = fold_lock(lease.fold());
            fold.finalize_pending(&mut final_events, cancelled);
        }
        if let Some(sender) = &lease.binding.events {
            for event in final_events {
                let _ = sender.send(event);
            }
        }

        let response = match outcome_result {
            Ok(response) => response,
            Err(error) => return Err(error),
        };
        let stop_reason = stop_reason_word(&response.stop_reason);
        if stop_reason == "cancelled" {
            return Err(AcpError::cancelled(
                format!(
                    "prompt turn for agent '{}' ended cancelled",
                    request.agent_id
                ),
                Some(session_id.clone()),
            ));
        }

        let state = lease.route.session_state();
        let (modes, current_mode, config_options, session_title) = if state.known {
            (
                state.modes,
                state.current_mode,
                state.config_options,
                state.title,
            )
        } else {
            (Vec::new(), None, Vec::new(), None)
        };
        let fold = fold_lock(lease.fold());
        Ok(AcpPromptOutcome {
            session_id,
            stop_reason,
            text: fold.text.clone(),
            thought_text: fold.thought_text.clone(),
            history_text,
            tools: fold.tool_calls(),
            usage: fold.usage.clone(),
            modes,
            current_mode,
            session_title,
            config_options,
            raw_updates: fold.raw_updates.clone(),
            raw_updates_truncated: fold.raw_updates_truncated,
            capability_gaps,
        })
    }

    /// Authenticate against the named agent with one advertised method.
    /// On success the reported auth status is refreshed best-effort so
    /// the snapshot reflects the new state without a second round trip
    /// from callers; agents that do not answer status keep their prior
    /// snapshot fields.
    pub async fn authenticate(&self, agent_id: &str, method_id: &str) -> AcpResult<()> {
        let cx = self.ensure_connected(agent_id).await?;
        cx.send_request(v1::AuthenticateRequest::new(v1::AuthMethodId::new(
            method_id.to_string(),
        )))
        .block_task()
        .await
        .map_err(AcpError::from)?;
        let _ = self.auth_status(agent_id).await;
        Ok(())
    }

    /// Query the agent's current auth status and merge it into the
    /// capability snapshot. Returns the state word and account labels.
    pub async fn auth_status(&self, agent_id: &str) -> AcpResult<(String, Vec<String>)> {
        let cx = self.ensure_connected(agent_id).await?;
        let response = cx
            .send_request(v1::AuthStatusRequest::new())
            .block_task()
            .await
            .map_err(AcpError::from)?;
        let state = crate::capabilities::auth_state_word(&response.state);
        let accounts = crate::capabilities::auth_accounts_from(&response);
        self.update_snapshot_auth(agent_id, state.clone(), accounts.clone());
        Ok((state, accounts))
    }

    /// Switch the mode of a routed session, skipping no-op switches and
    /// rejecting modes the session's negotiated state does not offer.
    pub async fn set_session_mode(
        &self,
        agent_id: &str,
        session_id: &str,
        mode_id: &str,
    ) -> AcpResult<()> {
        let cx = self.ensure_connected(agent_id).await?;
        let route = self.runtime(agent_id)?.route(session_id);
        if let Some(route) = &route {
            let state = route.session_state();
            if state.known {
                if state.current_mode.as_deref() == Some(mode_id) {
                    return Ok(());
                }
                if state.modes.iter().all(|mode| mode.id != mode_id) {
                    return Err(AcpError::CapabilityUnavailable(format!(
                        "agent '{agent_id}' does not offer session mode '{mode_id}'"
                    )));
                }
            }
        }
        cx.send_request(v1::SetSessionModeRequest::new(
            v1::SessionId::new(session_id.to_string()),
            v1::SessionModeId::new(mode_id.to_string()),
        ))
        .block_task()
        .await
        .map_err(AcpError::from)?;
        if let Some(route) = route {
            route.update_session_state(|state| {
                state.current_mode = Some(mode_id.to_string());
            });
        }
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
        let route = self.runtime(agent_id)?.route(session_id);
        if let Some(route) = &route {
            let state = route.session_state();
            if state.known && state.applied_configs.get(config_id) == Some(value) {
                return Ok(());
            }
            if state.known
                && !state.config_options.is_empty()
                && state
                    .config_options
                    .iter()
                    .all(|option| option.id != config_id)
            {
                return Err(AcpError::CapabilityUnavailable(format!(
                    "agent '{agent_id}' does not offer session config option '{config_id}'"
                )));
            }
        }
        cx.send_request(v1::SetSessionConfigOptionRequest::new(
            v1::SessionId::new(session_id.to_string()),
            v1::SessionConfigId::new(config_id.to_string()),
            to_wire_option_value(value),
        ))
        .block_task()
        .await
        .map_err(AcpError::from)?;
        if let Some(route) = route {
            route.update_session_state(|state| {
                state
                    .applied_configs
                    .insert(config_id.to_string(), value.clone());
            });
        }
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::tool::acp_connection::AcpServerConfigBase;

    #[test]
    fn layered_defaults_prefer_favorites_over_defaults() {
        let mut defaults = HashMap::new();
        defaults.insert("model".to_string(), AcpConfigValue::Id("slow".to_string()));
        defaults.insert("fast".to_string(), AcpConfigValue::Bool(false));
        let mut favorites = HashMap::new();
        favorites.insert("model".to_string(), AcpConfigValue::Id("fast".to_string()));
        let base = AcpServerConfigBase {
            disabled: None,
            lifecycle: None,
            connect_timeout_secs: None,
            idle_timeout_secs: None,
            trust: None,
            protocol_negotiation: None,
            default_mode: None,
            default_config_options: Some(defaults),
            favorite_config_option_values: Some(favorites),
        };
        let layered = layered_config_defaults(&base);
        assert_eq!(
            layered.get("model"),
            Some(&AcpConfigValue::Id("fast".to_string()))
        );
        assert_eq!(layered.get("fast"), Some(&AcpConfigValue::Bool(false)));
    }
}
