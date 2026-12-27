//! External ACP agent surface: configured-agent listing, passive status
//! reads, explicit probing, authentication, settings entry editing with
//! hot reload, and direct sessions against external agents.
//!
//! A direct session is a wf-side record binding one configured agent to
//! a sequence of prompt turns: the ACP session id learned from the
//! first turn is reused for later turns, each turn's outcome folds into
//! the session history, and deleting the session cancels a turn that is
//! still in flight. Permission requests on this surface follow the host
//! approval wiring (policy first, human interaction on Ask, fail closed
//! when no interaction channel is attached).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::Mutex as TokioMutex;
use tokio_util::sync::CancellationToken;

use wf_acp::session::{AcpConfigOptionSelection, AcpPromptOutcome, AcpSessionSelection};
use wf_execution_shared::acp_permission_decider;
use wf_types::config::file_scope::ResolvedFileScope;
use wf_types::tool::acp_connection::{
    AcpAgentConfig, AcpCapabilitySnapshot, AcpConfigOptionInfo, AcpConfigValue, AcpServerStatus,
    AcpSessionModeInfo,
};

use crate::infra::context::ApiContext;
use crate::workflow::tool_approval_handler::host_approval_options;

/// One configured external agent as seen by management surfaces.
#[derive(Debug, Clone)]
pub struct AcpAgentInfo {
    pub agent_id: String,
    pub config: AcpAgentConfig,
    pub status: AcpServerStatus,
    /// Latest negotiation snapshot; absent until a connection succeeds.
    pub snapshot: Option<AcpCapabilitySnapshot>,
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

/// Authenticate against the named agent with one advertised method and
/// return the refreshed capability snapshot (auth state included when
/// the agent reports it).
pub async fn acp_authenticate(
    ctx: &ApiContext,
    agent_id: &str,
    method_id: &str,
) -> Result<AcpCapabilitySnapshot, String> {
    let manager = ctx
        .acp_manager
        .as_ref()
        .ok_or_else(|| "external ACP agents are not configured in this runtime".to_string())?;
    manager
        .authenticate(agent_id, method_id)
        .await
        .map_err(|error| error.to_string())?;
    manager.snapshot(agent_id).ok_or_else(|| {
        format!("ACP agent '{agent_id}' authenticated but produced no capability snapshot")
    })
}

fn manager_or_err(ctx: &ApiContext) -> Result<Arc<wf_acp::AcpConnectionManager>, String> {
    ctx.acp_manager
        .clone()
        .ok_or_else(|| "external ACP agents are not configured in this runtime".to_string())
}

// ---------------------------------------------------------------------------
// Settings entry editing (hot reload)
// ---------------------------------------------------------------------------

/// Replace redaction placeholders in an incoming config with the values
/// already stored for the same entry. Listing scrubs secrets to
/// `<redacted>`; an edit round-trip must not persist that placeholder
/// over the real secret, and a placeholder with nothing stored behind
/// it is an explicit error rather than a literal secret value.
fn restore_redacted_secrets(
    incoming: &mut AcpAgentConfig,
    existing: Option<&AcpAgentConfig>,
) -> Result<(), String> {
    fn restore_map(
        incoming: &mut HashMap<String, String>,
        existing: Option<&HashMap<String, String>>,
        surface: &str,
    ) -> Result<(), String> {
        for (key, value) in incoming.iter_mut() {
            if value != "<redacted>" {
                continue;
            }
            match existing.and_then(|map| map.get(key)) {
                Some(real) => *value = real.clone(),
                None => {
                    return Err(format!(
                        "{surface} '{key}' still holds the redaction placeholder; provide the real value"
                    ));
                }
            }
        }
        Ok(())
    }

    match incoming {
        AcpAgentConfig::Stdio(stdio) => {
            let existing_env = match existing {
                Some(AcpAgentConfig::Stdio(existing_stdio)) => existing_stdio.env.as_ref(),
                _ => None,
            };
            if let Some(env) = &mut stdio.env {
                restore_map(env, existing_env, "env")?;
            }
            Ok(())
        }
        AcpAgentConfig::Remote(remote) => {
            let existing_remote = match existing {
                Some(AcpAgentConfig::Remote(existing_remote)) => Some(existing_remote),
                _ => None,
            };
            if let Some(headers) = &mut remote.headers {
                // Headers are a JSON metadata map; only string values can
                // carry the placeholder the listing scrub writes. With no
                // stored entry behind a placeholder the restore below
                // errors instead of persisting the placeholder itself.
                let existing_strings: HashMap<String, String> = existing_remote
                    .and_then(|existing| existing.headers.as_ref())
                    .map(|headers| {
                        headers
                            .iter()
                            .filter_map(|(key, value)| {
                                value.as_str().map(|text| (key.clone(), text.to_string()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                for (key, value) in headers.iter_mut() {
                    if value.as_str() == Some("<redacted>") {
                        match existing_strings.get(key) {
                            Some(real) => {
                                *value = serde_json::Value::String(real.clone());
                            }
                            None => {
                                return Err(format!(
                                    "header '{key}' still holds the redaction placeholder; provide the real value"
                                ));
                            }
                        }
                    }
                }
            }
            Ok(())
        }
    }
}

fn load_write_settings(
    path: &PathBuf,
) -> Result<wf_types::tool::acp_connection::AcpSettings, String> {
    if !path.exists() {
        return Ok(wf_types::tool::acp_connection::AcpSettings::default());
    }
    wf_config::acp::load_acp_settings(path).map_err(|error| {
        format!(
            "refusing to edit unparseable ACP settings file {}: {error}",
            path.display()
        )
    })
}

/// Create or replace one settings entry, persist it to the configured
/// write file, and hot-reload it into the live connection manager.
pub async fn acp_upsert_agent(
    ctx: &ApiContext,
    agent_id: &str,
    mut config: AcpAgentConfig,
) -> Result<AcpAgentInfo, String> {
    if agent_id.is_empty() {
        return Err("agent id is required".to_string());
    }
    let manager = manager_or_err(ctx)?;
    let path = ctx.acp_settings_write_path.clone().ok_or_else(|| {
        "no ACP settings file is configured for editing in this runtime".to_string()
    })?;
    let mut settings = load_write_settings(&path)?;
    let existing = settings.agents.get(agent_id).cloned();
    restore_redacted_secrets(&mut config, existing.as_ref())?;
    settings.agents.insert(agent_id.to_string(), config.clone());
    wf_config::acp::write_acp_settings(&path, &settings)
        .map_err(|error| format!("failed to write ACP settings: {error}"))?;
    manager.register(agent_id.to_string(), config).await;
    acp_agents(ctx)
        .into_iter()
        .find(|info| info.agent_id == agent_id)
        .ok_or_else(|| format!("ACP agent '{agent_id}' vanished after registration"))
}

/// Remove one settings entry, persist the removal, and unregister it
/// from the live manager (tearing its connection down). Direct sessions
/// bound to the agent are cancelled and dropped with it.
pub async fn acp_delete_agent(ctx: &ApiContext, agent_id: &str) -> Result<(), String> {
    let manager = manager_or_err(ctx)?;
    let path = ctx.acp_settings_write_path.clone().ok_or_else(|| {
        "no ACP settings file is configured for editing in this runtime".to_string()
    })?;
    let mut settings = load_write_settings(&path)?;
    settings.agents.remove(agent_id);
    wf_config::acp::write_acp_settings(&path, &settings)
        .map_err(|error| format!("failed to write ACP settings: {error}"))?;
    manager.unregister(agent_id).await;
    ctx.acp_direct_sessions.drop_agent(agent_id).await;
    Ok(())
}

// ---------------------------------------------------------------------------
// Direct sessions
// ---------------------------------------------------------------------------

/// One finished direct turn as kept in session history.
#[derive(Debug, Clone, Serialize)]
pub struct AcpDirectTurnRecord {
    pub prompt: String,
    pub stop_reason: String,
    pub text: String,
    pub acp_session_id: Option<String>,
    pub mode: Option<String>,
    pub title: Option<String>,
    pub modes: Vec<AcpSessionModeInfo>,
    pub config_options: Vec<AcpConfigOptionInfo>,
    /// Short summaries of plan/notice/compaction updates the agent sent
    /// during the turn (the raw stream has no dedicated event variant).
    pub notices: Vec<String>,
    pub error: Option<String>,
}

/// A direct session as exposed to management surfaces.
#[derive(Debug, Clone, Serialize)]
pub struct AcpDirectSessionInfo {
    pub session_id: String,
    pub agent_id: String,
    pub acp_session_id: Option<String>,
    pub cwd: PathBuf,
    pub history: Vec<AcpDirectTurnRecord>,
}

struct DirectSessionState {
    acp_session_id: Option<String>,
    load_on_first_turn: bool,
    history: Vec<AcpDirectTurnRecord>,
}

struct AcpDirectSessionRecord {
    session_id: String,
    agent_id: String,
    cwd: PathBuf,
    system_prompt: Option<String>,
    cancel: CancellationToken,
    state: std::sync::Mutex<DirectSessionState>,
}

impl AcpDirectSessionRecord {
    fn select_for_turn(&self) -> AcpSessionSelection {
        let mut state = lock_state(&self.state);
        let session_id = state.acp_session_id.clone();
        let load_on_first_turn = state.load_on_first_turn;
        state.load_on_first_turn = false;
        match (session_id, load_on_first_turn) {
            (Some(session_id), true) => AcpSessionSelection::Load { session_id },
            (Some(session_id), false) => AcpSessionSelection::Existing { session_id },
            (None, _) => AcpSessionSelection::New,
        }
    }

    fn system_prompt_for_turn(&self, selection: &AcpSessionSelection) -> Option<String> {
        match selection {
            AcpSessionSelection::New | AcpSessionSelection::Load { .. } => {
                self.system_prompt.clone()
            }
            AcpSessionSelection::Existing { .. } => None,
        }
    }

    fn record_outcome(&self, prompt: &str, outcome: &AcpPromptOutcome) {
        let mut state = lock_state(&self.state);
        state.acp_session_id = Some(outcome.session_id.clone());
        state.history.push(AcpDirectTurnRecord {
            prompt: prompt.to_string(),
            stop_reason: outcome.stop_reason.clone(),
            text: outcome.text.clone(),
            acp_session_id: Some(outcome.session_id.clone()),
            mode: outcome.current_mode.clone(),
            title: outcome.session_title.clone(),
            modes: outcome.modes.clone(),
            config_options: outcome.config_options.clone(),
            notices: notice_summaries(&outcome.raw_updates),
            error: None,
        });
        if state.history.len() > 100 {
            let excess = state.history.len() - 100;
            state.history.drain(..excess);
        }
    }

    fn record_error(&self, prompt: &str, error: &wf_acp::AcpError) {
        let mut state = lock_state(&self.state);
        if let Some(session_id) = error.session_id() {
            state.acp_session_id = Some(session_id.to_string());
        }
        let current_session_id = state.acp_session_id.clone();
        state.history.push(AcpDirectTurnRecord {
            prompt: prompt.to_string(),
            stop_reason: "error".to_string(),
            text: String::new(),
            acp_session_id: current_session_id,
            mode: None,
            title: None,
            modes: Vec::new(),
            config_options: Vec::new(),
            notices: Vec::new(),
            error: Some(error.to_string()),
        });
    }

    fn info(&self) -> AcpDirectSessionInfo {
        let state = lock_state(&self.state);
        AcpDirectSessionInfo {
            session_id: self.session_id.clone(),
            agent_id: self.agent_id.clone(),
            acp_session_id: state.acp_session_id.clone(),
            cwd: self.cwd.clone(),
            history: state.history.clone(),
        }
    }
}

fn lock_state(
    state: &std::sync::Mutex<DirectSessionState>,
) -> std::sync::MutexGuard<'_, DirectSessionState> {
    match state.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Summaries of the update kinds that have no dedicated event variant
/// (plan, notice, compaction), for display in session history.
fn notice_summaries(raw_updates: &[serde_json::Value]) -> Vec<String> {
    const KINDS: &[&str] = &[
        "plan",
        "plan_update",
        "plan_removed",
        "notice",
        "compaction_update",
        "compaction_summary_chunk",
    ];
    let mut summaries = Vec::new();
    for update in raw_updates {
        let Some(object) = update.as_object() else {
            continue;
        };
        for kind in KINDS {
            if let Some(payload) = object.get(*kind) {
                let text = payload.to_string();
                let truncated: String = text.chars().take(300).collect();
                summaries.push(format!("{kind}: {truncated}"));
                break;
            }
        }
        if summaries.len() >= 5 {
            break;
        }
    }
    summaries
}

/// Registry of direct ACP sessions owned by one API context.
pub struct AcpDirectSessionRegistry {
    sessions: TokioMutex<HashMap<String, Arc<AcpDirectSessionRecord>>>,
}

impl AcpDirectSessionRegistry {
    pub fn new() -> Self {
        Self {
            sessions: TokioMutex::new(HashMap::new()),
        }
    }

    async fn create(&self, record: AcpDirectSessionRecord) -> Result<AcpDirectSessionInfo, String> {
        let info = record.info();
        let mut sessions = self.sessions.lock().await;
        sessions.insert(record.session_id.clone(), Arc::new(record));
        Ok(info)
    }

    async fn get(&self, session_id: &str) -> Option<Arc<AcpDirectSessionRecord>> {
        self.sessions.lock().await.get(session_id).cloned()
    }

    /// Cancel and drop one session. Returns whether it existed.
    pub async fn delete(&self, session_id: &str) -> bool {
        let record = self.sessions.lock().await.remove(session_id);
        match record {
            Some(record) => {
                record.cancel.cancel();
                true
            }
            None => false,
        }
    }

    /// Cancel and drop every session bound to one agent.
    pub async fn drop_agent(&self, agent_id: &str) {
        let mut sessions = self.sessions.lock().await;
        let ids: Vec<String> = sessions
            .iter()
            .filter(|(_, record)| record.agent_id == agent_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Some(record) = sessions.remove(&id) {
                record.cancel.cancel();
            }
        }
    }
}

impl Default for AcpDirectSessionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Create a direct session bound to one configured agent. No ACP
/// session is started until the first turn; supplying an ACP session
/// id with `load_session` makes the first turn restore it with replay.
pub async fn acp_create_direct_session(
    ctx: &ApiContext,
    agent_id: &str,
    cwd: Option<PathBuf>,
    session_id: Option<String>,
    load_session: bool,
    system_prompt: Option<String>,
) -> Result<AcpDirectSessionInfo, String> {
    let manager = manager_or_err(ctx)?;
    if manager.config(agent_id).is_none() {
        return Err(format!("unknown ACP agent '{agent_id}'"));
    }
    let cwd = cwd.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let record = AcpDirectSessionRecord {
        session_id: wf_common::generate_id(),
        agent_id: agent_id.to_string(),
        cwd,
        system_prompt,
        cancel: CancellationToken::new(),
        state: std::sync::Mutex::new(DirectSessionState {
            acp_session_id: session_id,
            load_on_first_turn: load_session,
            history: Vec::new(),
        }),
    };
    ctx.acp_direct_sessions.create(record).await
}

/// Read one direct session with its folded turn history.
pub async fn acp_direct_session(
    ctx: &ApiContext,
    session_id: &str,
) -> Result<AcpDirectSessionInfo, String> {
    let record = ctx
        .acp_direct_sessions
        .get(session_id)
        .await
        .ok_or_else(|| format!("unknown ACP direct session '{session_id}'"))?;
    Ok(record.info())
}

/// Delete one direct session, cancelling its in-flight turn if any.
pub async fn acp_delete_direct_session(ctx: &ApiContext, session_id: &str) -> bool {
    ctx.acp_direct_sessions.delete(session_id).await
}

fn direct_scope(cwd: &PathBuf) -> ResolvedFileScope {
    let root = cwd.display().to_string();
    ResolvedFileScope {
        conflict_mode_overrides: Vec::new(),
        enabled: true,
        read_prefixes: vec![root.clone()],
        write_prefixes: vec![root.clone()],
        checkpoint_prefixes: vec![root.clone()],
        untracked_write_prefixes: Vec::new(),
        workdir: Some(root),
        checkpoint_ignore_patterns: Vec::new(),
        checkpoint_force_include_prefixes: Vec::new(),
    }
}

/// Run one prompt turn inside a direct session. The turn joins the
/// session history on both success and failure; a timeout or cancel
/// still yields a resumable session id when the agent created one.
pub async fn acp_run_direct_turn(
    ctx: &ApiContext,
    session_id: &str,
    prompt: &str,
    mode: Option<String>,
    config_options: Option<HashMap<String, AcpConfigValue>>,
    timeout_ms: Option<u64>,
) -> Result<AcpPromptOutcome, String> {
    if prompt.is_empty() {
        return Err("prompt is required".to_string());
    }
    let manager = manager_or_err(ctx)?;
    let record = ctx
        .acp_direct_sessions
        .get(session_id)
        .await
        .ok_or_else(|| format!("unknown ACP direct session '{session_id}'"))?;

    // Host approval wiring: policy options always resolve (balanced
    // defaults when the host did not configure approval). No interaction
    // handler attaches here: this surface owns no conversation flow that
    // could deliver an Ask to a human, so policy Asks fail closed
    // (Cancelled) instead of hanging a turn nobody can answer.
    let options = host_approval_options(ctx);
    let decider = acp_permission_decider(Some(options), None);

    // One stable execution id per direct session keeps its checkpoint
    // history continuous across turns instead of fragmenting per turn.
    let execution_id = format!("acp-direct-{session_id}");
    let scope = direct_scope(&record.cwd);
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
    if let Some(coordinator) = ctx.workspace_coordinator() {
        coordinator.ensure_session(session_id, None, Some(std::path::Path::new(&record.cwd)));
        coordinator.register_execution(session_id, &execution_id, None);
        let baseline = coordinator.observation_hashes(&execution_id);
        tool_ctx = tool_ctx
            .with_workspace_baseline(Some(baseline))
            .with_workspace_coordinator(Some(coordinator.clone()));
    }

    let host = wf_tools::acp::host_for_context(
        tool_ctx,
        record.cwd.clone(),
        ctx.tool_registry.shell_config(),
        Some(ctx.sandbox.clone()),
    );
    let selections: Vec<AcpConfigOptionSelection> = config_options
        .unwrap_or_default()
        .into_iter()
        .map(|(config_id, value)| AcpConfigOptionSelection { config_id, value })
        .collect();

    let selection = record.select_for_turn();
    let system_prompt = record.system_prompt_for_turn(&selection);
    let mut request = wf_acp::session::AcpPromptRequest::text_turn(
        record.agent_id.clone(),
        record.cwd.clone(),
        selection,
        prompt.to_string(),
        host,
    );
    request.cancellation = Some(record.cancel.clone());
    request.timeout = Some(
        timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(Duration::from_secs(600)),
    );
    request.system_prompt = system_prompt;
    request.mode = mode;
    request.config_options = selections;

    match manager.run_prompt(request).await {
        Ok(outcome) => {
            record.record_outcome(prompt, &outcome);
            Ok(outcome)
        }
        Err(error) => {
            record.record_error(prompt, &error);
            Err(error.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::tool::acp_connection::{AcpServerConfigBase, AcpStdioConfig};

    fn stdio(env: Option<HashMap<String, String>>) -> AcpAgentConfig {
        AcpAgentConfig::Stdio(AcpStdioConfig {
            base: AcpServerConfigBase {
                disabled: None,
                lifecycle: None,
                connect_timeout_secs: None,
                idle_timeout_secs: None,
                trust: None,
                protocol_negotiation: None,
                default_mode: None,
                default_config_options: None,
                favorite_config_option_values: None,
            },
            command: "agent".to_string(),
            args: None,
            cwd: None,
            env,
        })
    }

    #[test]
    fn redacted_env_restores_stored_secret() {
        let existing = stdio(Some(HashMap::from([(
            "API_KEY".to_string(),
            "sk-real".to_string(),
        )])));
        let mut incoming = stdio(Some(HashMap::from([
            ("API_KEY".to_string(), "<redacted>".to_string()),
            ("OTHER".to_string(), "plain".to_string()),
        ])));
        restore_redacted_secrets(&mut incoming, Some(&existing)).expect("restore");
        match &incoming {
            AcpAgentConfig::Stdio(config) => {
                assert_eq!(config.env.as_ref().unwrap()["API_KEY"], "sk-real");
            }
            AcpAgentConfig::Remote(_) => panic!("stdio expected"),
        }
    }

    #[test]
    fn redacted_env_without_stored_secret_errors() {
        let mut incoming = stdio(Some(HashMap::from([(
            "API_KEY".to_string(),
            "<redacted>".to_string(),
        )])));
        let error = restore_redacted_secrets(&mut incoming, None)
            .expect_err("placeholder without stored value must error");
        assert!(error.contains("API_KEY"), "{error}");
    }

    #[test]
    fn notice_summaries_pick_plan_and_notice_kinds() {
        let updates = vec![
            serde_json::json!({"agent_message_chunk": {"content": {"type": "text", "text": "hi"}}}),
            serde_json::json!({"plan": {"entries": []}}),
            serde_json::json!({"notice": {"message": "heads up"}}),
        ];
        let summaries = notice_summaries(&updates);
        assert_eq!(summaries.len(), 2);
        assert!(summaries[0].starts_with("plan:"), "{}", summaries[0]);
        assert!(summaries[1].starts_with("notice:"), "{}", summaries[1]);
    }
}
