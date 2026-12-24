//! ACP connection management: per-agent entries with lazy/eager/keep-alive
//! lifecycles, one resident connection driver per entry, and session
//! routing from wire notifications/requests to per-turn hosts.
//!
//! The driver task owns the SDK connection; handlers registered on the
//! builder route by session id into the shared runtime registry and spawn
//! per-request tasks so a human approval wait never blocks dispatch.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, Mutex as TokioMutex};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};
use tokio_util::sync::CancellationToken;

use agent_client_protocol::v1::schema as v1;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::{ByteStreams, Client, ConnectTo};
use dashmap::DashMap;
use wf_types::events::ExecutionStreamEvent;
use wf_types::tool::acp_connection::{
    AcpAgentConfig, AcpCapabilitySnapshot, AcpConfigOptionInfo, AcpConfigOptionKindInfo,
    AcpConfigValue, AcpProtocolNegotiation, AcpServerLifecycle, AcpServerStatus,
    AcpSessionModeInfo, AcpSettings, AcpSideEffectTrust,
};

use crate::capabilities::snapshot_from_initialize;
use crate::error::{AcpError, AcpResult};
use crate::host::{
    AcpHost, AcpPermissionDecision, AcpPermissionOptionInfo, AcpPermissionRequest,
    AcpTerminalCreateRequest,
};
use crate::mapping::{apply_update, permission_kind_word, tool_kind_word, TurnFold};
use crate::process::{spawn_agent_process, terminate_spawned, SpawnedAgentProcess};

/// Client capabilities advertised during ACP initialize. The manager
/// derives them from what its hosts can actually serve; a probe declares
/// none so it never promises reverse-request surfaces it does not route.
#[derive(Debug, Clone)]
pub struct AcpClientCapabilities {
    pub fs_read_text_file: bool,
    pub fs_write_text_file: bool,
    pub terminal: bool,
    pub plan: bool,
    pub subagents: bool,
}

impl Default for AcpClientCapabilities {
    fn default() -> Self {
        Self {
            fs_read_text_file: true,
            fs_write_text_file: true,
            terminal: true,
            plan: true,
            subagents: true,
        }
    }
}

impl AcpClientCapabilities {
    pub fn none() -> Self {
        Self {
            fs_read_text_file: false,
            fs_write_text_file: false,
            terminal: false,
            plan: false,
            subagents: false,
        }
    }
}

/// Per-turn binding state held by the turn itself. Reverse requests route
/// to the active turn binding only, so concurrent turns on one session
/// never mix hosts, event sinks or cancellation tokens.
/// Bound on remembered per-session routes while a connection is live.
/// Excess routes with no active turn references are dropped on demand.
const MAX_SESSION_ROUTES: usize = 4096;

pub(crate) struct TurnBinding {
    pub host: Arc<dyn AcpHost>,
    pub events: Option<mpsc::UnboundedSender<ExecutionStreamEvent>>,
    pub fold: Arc<std::sync::Mutex<TurnFold>>,
    pub cancel: CancellationToken,
}

/// Session-level negotiated state remembered across turns on one session
/// route: modes, current mode, config options and applied selections.
#[derive(Debug, Clone, Default)]
pub(crate) struct SessionState {
    pub known: bool,
    pub modes: Vec<AcpSessionModeInfo>,
    pub current_mode: Option<String>,
    pub config_options: Vec<AcpConfigOptionInfo>,
    pub applied_configs: HashMap<String, AcpConfigValue>,
    pub title: Option<String>,
}

pub(crate) struct SessionRoute {
    pub prompt_lock: Arc<TokioMutex<()>>,
    pub active_turn: std::sync::Mutex<Option<Arc<TurnBinding>>>,
    pub state: std::sync::Mutex<SessionState>,
    refs: AtomicUsize,
    closed: std::sync::atomic::AtomicBool,
}

impl SessionRoute {
    fn new() -> Self {
        Self {
            prompt_lock: Arc::new(TokioMutex::new(())),
            active_turn: std::sync::Mutex::new(None),
            state: std::sync::Mutex::new(SessionState::default()),
            refs: AtomicUsize::new(0),
            closed: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn mark_closed(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(binding) = self.binding() {
            binding.cancel.cancel();
        }
        *lock(&self.active_turn) = None;
    }

    pub(crate) fn binding(&self) -> Option<Arc<TurnBinding>> {
        lock(&self.active_turn).clone()
    }

    pub(crate) fn set_binding(&self, binding: Arc<TurnBinding>) {
        *lock(&self.active_turn) = Some(binding);
    }

    pub(crate) fn clear_binding(&self, binding: &Arc<TurnBinding>) {
        let mut guard = lock(&self.active_turn);
        if guard
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, binding))
        {
            *guard = None;
        }
    }

    pub(crate) fn session_state(&self) -> SessionState {
        lock(&self.state).clone()
    }

    pub(crate) fn set_session_state(&self, state: SessionState) {
        *lock(&self.state) = state;
    }

    pub(crate) fn update_session_state(&self, update: impl FnOnce(&mut SessionState)) {
        update(&mut lock(&self.state));
    }

    /// Merge agent-initiated state updates into the remembered session
    /// state so later turns report and dedupe against live values rather
    /// than the snapshot taken at session setup.
    pub(crate) fn apply_live_update(&self, update: &v1::SessionUpdate) {
        match update {
            v1::SessionUpdate::CurrentModeUpdate(mode) => {
                let current = mode.current_mode_id.0.to_string();
                self.update_session_state(|state| state.current_mode = Some(current));
            }
            v1::SessionUpdate::ConfigOptionUpdate(options) => {
                let options =
                    crate::capabilities::config_options_from(&Some(options.config_options.clone()));
                self.update_session_state(|state| {
                    for option in &options {
                        let value = match &option.kind {
                            AcpConfigOptionKindInfo::Select { current_value, .. } => {
                                AcpConfigValue::Id(current_value.clone())
                            }
                            AcpConfigOptionKindInfo::Boolean { current_value } => {
                                AcpConfigValue::Bool(*current_value)
                            }
                        };
                        state.applied_configs.insert(option.id.clone(), value);
                    }
                    state.config_options = options;
                });
            }
            v1::SessionUpdate::SessionInfoUpdate(info) => {
                use agent_client_protocol::schema::MaybeUndefined;
                match &info.title {
                    MaybeUndefined::Value(title) => {
                        let title = title.clone();
                        self.update_session_state(|state| state.title = Some(title));
                    }
                    MaybeUndefined::Null => {
                        self.update_session_state(|state| state.title = None);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

pub(crate) struct ConnectionRuntime {
    sessions: std::sync::Mutex<HashMap<String, Arc<SessionRoute>>>,
    pub trust: AcpSideEffectTrust,
    pub process: TokioMutex<Option<SpawnedAgentProcess>>,
}

impl ConnectionRuntime {
    fn new(trust: AcpSideEffectTrust) -> Self {
        Self {
            sessions: std::sync::Mutex::new(HashMap::new()),
            trust,
            process: TokioMutex::new(None),
        }
    }

    pub(crate) fn route(&self, session_id: &str) -> Option<Arc<SessionRoute>> {
        lock(&self.sessions).get(session_id).cloned()
    }

    /// Acquire one reference to a session route and its prompt lock. Routes
    /// persist across turns so session-level negotiated state (modes,
    /// config options) survives; teardown clears the table, and an oversized
    /// table drops idle routes with no active turn references.
    pub(crate) fn acquire_route(&self, session_id: &str) -> Arc<SessionRoute> {
        let mut map = lock(&self.sessions);
        if !map.contains_key(session_id) && map.len() >= MAX_SESSION_ROUTES {
            map.retain(|_, route| route.refs.load(Ordering::SeqCst) > 0);
        }
        let route = map
            .entry(session_id.to_string())
            .or_insert_with(|| Arc::new(SessionRoute::new()))
            .clone();
        route.refs.fetch_add(1, Ordering::SeqCst);
        route
    }

    pub(crate) fn release_route(&self, _session_id: &str, route: &Arc<SessionRoute>) {
        let _guard = lock(&self.sessions);
        route.refs.fetch_sub(1, Ordering::SeqCst);
    }

    pub(crate) fn active_binding(&self, session_id: &str) -> Option<Arc<TurnBinding>> {
        self.route(session_id).and_then(|route| route.binding())
    }

    /// Cancel every active turn binding and clear the route table. Waiting
    /// turns keep their route references until they unwind, then the
    /// release is a no-op on the already emptied table.
    pub(crate) fn clear(&self) {
        let routes: Vec<Arc<SessionRoute>> = lock(&self.sessions).values().cloned().collect();
        for route in routes {
            route.mark_closed();
        }
        lock(&self.sessions).clear();
    }
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

struct ConnectionEntry {
    agent_id: String,
    config: AcpAgentConfig,
    client_capabilities: AcpClientCapabilities,
    status: std::sync::Mutex<AcpServerStatus>,
    snapshot: std::sync::Mutex<Option<AcpCapabilitySnapshot>>,
    connection: std::sync::Mutex<Option<ConnectionTo<agent_client_protocol::Agent>>>,
    runtime: Arc<ConnectionRuntime>,
    connect_lock: TokioMutex<()>,
    driver: TokioMutex<Option<tokio::task::JoinHandle<()>>>,
    shutdown: std::sync::Mutex<CancellationToken>,
    last_activity: std::sync::Mutex<std::time::Instant>,
    active_turns: AtomicUsize,
}

impl ConnectionEntry {
    fn new(
        agent_id: String,
        config: AcpAgentConfig,
        client_capabilities: AcpClientCapabilities,
    ) -> Self {
        let trust = config.base().trust_or_default();
        Self {
            agent_id,
            config,
            client_capabilities,
            status: std::sync::Mutex::new(AcpServerStatus::Disconnected),
            snapshot: std::sync::Mutex::new(None),
            connection: std::sync::Mutex::new(None),
            runtime: Arc::new(ConnectionRuntime::new(trust)),
            connect_lock: TokioMutex::new(()),
            driver: TokioMutex::new(None),
            shutdown: std::sync::Mutex::new(CancellationToken::new()),
            last_activity: std::sync::Mutex::new(std::time::Instant::now()),
            active_turns: AtomicUsize::new(0),
        }
    }

    fn set_status(&self, status: AcpServerStatus) {
        *lock(&self.status) = status;
    }

    fn touch(&self) {
        *lock(&self.last_activity) = std::time::Instant::now();
    }

    fn begin_turn(self: &Arc<Self>) -> TurnGuard {
        self.active_turns.fetch_add(1, Ordering::SeqCst);
        self.touch();
        TurnGuard {
            entry: self.clone(),
        }
    }

    /// Capabilities this entry actually advertises at initialize: a
    /// remote entry never advertises fs or terminal, so a remote agent
    /// cannot drive local files or commands through reverse requests.
    fn effective_client_capabilities(&self) -> AcpClientCapabilities {
        match &self.config {
            AcpAgentConfig::Remote(_) => AcpClientCapabilities {
                fs_read_text_file: false,
                fs_write_text_file: false,
                terminal: false,
                plan: self.client_capabilities.plan,
                subagents: self.client_capabilities.subagents,
            },
            AcpAgentConfig::Stdio(_) => self.client_capabilities.clone(),
        }
    }

    async fn process_stderr_tail(&self) -> String {
        let guard = self.runtime.process.lock().await;
        guard
            .as_ref()
            .map(|process| process.stderr_tail())
            .unwrap_or_default()
    }

    /// Idle timeout elapsed with no active turn holding the connection.
    /// Keep-alive entries are exempt: their operator opted into a pinned
    /// connection regardless of the idle window.
    fn idle_timed_out(&self) -> bool {
        if self.config.base().lifecycle_or_default() == AcpServerLifecycle::KeepAlive {
            return false;
        }
        let idle_secs = self.config.base().idle_timeout_secs.unwrap_or(0);
        if idle_secs == 0 || self.active_turns.load(Ordering::SeqCst) > 0 {
            return false;
        }
        lock(&self.last_activity).elapsed() >= Duration::from_secs(idle_secs)
    }

    async fn teardown(&self) {
        lock(&self.shutdown).cancel();
        if let Some(process) = self.runtime.process.lock().await.take() {
            terminate_spawned(&process).await;
            // Dropping the process drops stdin, which is the stdio EOF the
            // agent observes on its way out.
        }
        if let Some(handle) = self.driver.lock().await.take() {
            handle.abort();
        }
        *lock(&self.connection) = None;
        *lock(&self.snapshot) = None;
        self.runtime.clear();
        self.set_status(AcpServerStatus::Disconnected);
    }
}

pub(crate) struct TurnGuard {
    entry: Arc<ConnectionEntry>,
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        self.entry.active_turns.fetch_sub(1, Ordering::SeqCst);
        self.entry.touch();
    }
}

/// Registry of configured external ACP agents and their live connections.
pub struct AcpConnectionManager {
    entries: DashMap<String, Arc<ConnectionEntry>>,
    client_capabilities: AcpClientCapabilities,
    idle_sweeper: TokioMutex<Option<tokio::task::JoinHandle<()>>>,
    sweeper_shutdown: std::sync::Mutex<CancellationToken>,
    background_turns: DashMap<String, BackgroundTurnRecord>,
}

impl Default for AcpConnectionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl AcpConnectionManager {
    pub fn new() -> Self {
        Self {
            entries: DashMap::new(),
            client_capabilities: AcpClientCapabilities::default(),
            idle_sweeper: TokioMutex::new(None),
            sweeper_shutdown: std::sync::Mutex::new(CancellationToken::new()),
            background_turns: DashMap::new(),
        }
    }

    /// Start the background idle sweep (idempotent): every few seconds,
    /// entries past their idle window with no active turn disconnect.
    /// Without a request stream to piggyback on, connections would
    /// otherwise stay pinned until the next turn on any agent.
    pub fn start_idle_sweeper(self: &Arc<Self>) {
        let mut guard = match self.idle_sweeper.try_lock() {
            Ok(guard) => guard,
            Err(_) => return,
        };
        if guard.is_some() {
            return;
        }
        let shutdown = CancellationToken::new();
        *lock(&self.sweeper_shutdown) = shutdown.clone();
        let manager = self.clone();
        *guard = Some(tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {
                        manager.disconnect_idle().await;
                    }
                }
            }
        }));
    }

    /// Declare which reverse-request surfaces the manager's hosts can
    /// serve; initialize advertises exactly those.
    pub fn with_client_capabilities(mut self, capabilities: AcpClientCapabilities) -> Self {
        self.client_capabilities = capabilities;
        self
    }

    pub(crate) fn begin_turn(&self, agent_id: &str) -> AcpResult<TurnGuard> {
        let entry = self.entry(agent_id)?;
        Ok(entry.begin_turn())
    }

    /// Register (or replace) one agent configuration. Eager and keep-alive
    /// entries connect immediately; lazy entries connect on first use.
    pub async fn register(&self, agent_id: impl Into<String>, config: AcpAgentConfig) {
        let agent_id = agent_id.into();
        let entry = Arc::new(ConnectionEntry::new(
            agent_id.clone(),
            config,
            self.client_capabilities.clone(),
        ));
        let eager = entry.config.base().lifecycle_or_default() != AcpServerLifecycle::Lazy;
        if let Some(previous) = self.entries.insert(agent_id.clone(), entry) {
            previous.teardown().await;
        }
        if eager {
            if let Err(error) = self.ensure_connected(&agent_id).await {
                tracing::warn!(
                    agent = %agent_id,
                    error = %error,
                    "ACP agent failed to connect at registration"
                );
            }
        }
    }

    /// Register every entry from a merged settings object.
    pub async fn register_settings(&self, settings: &AcpSettings) {
        for (agent_id, config) in &settings.agents {
            self.register(agent_id.clone(), config.clone()).await;
        }
    }

    pub fn list_agent_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.entries.iter().map(|e| e.key().clone()).collect();
        ids.sort();
        ids
    }

    pub fn config(&self, agent_id: &str) -> Option<AcpAgentConfig> {
        self.entries.get(agent_id).map(|e| e.config.clone())
    }

    pub fn status(&self, agent_id: &str) -> Option<AcpServerStatus> {
        self.entries.get(agent_id).map(|e| lock(&e.status).clone())
    }

    pub(crate) fn update_snapshot_auth(
        &self,
        agent_id: &str,
        state: String,
        accounts: Vec<String>,
    ) {
        if let Some(entry) = self.entries.get(agent_id) {
            let mut snapshot = lock(&entry.snapshot);
            if let Some(snapshot) = snapshot.as_mut() {
                snapshot.auth_state = Some(state);
                snapshot.auth_accounts = accounts;
            }
        }
    }

    pub fn snapshot(&self, agent_id: &str) -> Option<AcpCapabilitySnapshot> {
        self.entries
            .get(agent_id)
            .and_then(|e| lock(&e.snapshot).clone())
    }

    fn entry(&self, agent_id: &str) -> AcpResult<Arc<ConnectionEntry>> {
        self.entries
            .get(agent_id)
            .map(|e| e.clone())
            .ok_or_else(|| AcpError::NotConfigured(agent_id.to_string()))
    }

    pub(crate) fn runtime(&self, agent_id: &str) -> AcpResult<Arc<ConnectionRuntime>> {
        Ok(self.entry(agent_id)?.runtime.clone())
    }

    /// Disconnect one agent and drop its capability snapshot.
    pub async fn disconnect(&self, agent_id: &str) {
        if let Some(entry) = self.entries.get(agent_id) {
            entry.teardown().await;
        }
    }

    /// Remove one agent registration entirely and tear its connection
    /// down. Used when a settings entry is deleted or disabled out from
    /// under the running manager.
    pub async fn unregister(&self, agent_id: &str) {
        if let Some((_, entry)) = self.entries.remove(agent_id) {
            entry.teardown().await;
        }
    }

    /// Shut down every live connection; processes terminate in bounded time.
    pub async fn shutdown(&self) {
        lock(&self.sweeper_shutdown).cancel();
        if let Some(handle) = self.idle_sweeper.lock().await.take() {
            handle.abort();
        }
        for entry in self.entries.iter() {
            entry.value().teardown().await;
        }
    }

    /// Disconnect agents whose idle timeout expired and that have no
    /// active turn. Returns their ids.
    pub async fn disconnect_idle(&self) -> Vec<String> {
        let mut disconnected = Vec::new();
        for entry in self.entries.iter() {
            if entry.value().idle_timed_out() {
                entry.value().teardown().await;
                disconnected.push(entry.key().clone());
            }
        }
        disconnected
    }

    /// Brief live probe: initialize an isolated short-lived connection and
    /// immediately tear it down, returning the snapshot. The shared entry,
    /// its active sessions and its stored snapshot are untouched. Starts
    /// no session and triggers no authentication flow.
    pub async fn probe(&self, agent_id: &str) -> AcpResult<AcpCapabilitySnapshot> {
        let config = self
            .config(agent_id)
            .ok_or_else(|| AcpError::NotConfigured(agent_id.to_string()))?;
        let probe_entry = Arc::new(ConnectionEntry::new(
            agent_id.to_string(),
            config,
            AcpClientCapabilities::none(),
        ));
        let result = Self::connect_entry(&probe_entry).await;
        if let Err(error) = result {
            probe_entry.teardown().await;
            return Err(error);
        }
        let snapshot = lock(&probe_entry.snapshot).clone();
        probe_entry.teardown().await;
        snapshot.ok_or_else(|| {
            AcpError::Connection(format!(
                "ACP agent '{agent_id}' negotiation produced no snapshot"
            ))
        })
    }

    /// Ensure a live initialized connection exists, connecting lazily on
    /// first use. Returns once the capability snapshot is stored.
    pub async fn ensure_connected(
        &self,
        agent_id: &str,
    ) -> AcpResult<ConnectionTo<agent_client_protocol::Agent>> {
        let entry = self.entry(agent_id)?;
        Self::connect_entry(&entry).await
    }

    async fn connect_entry(
        entry: &Arc<ConnectionEntry>,
    ) -> AcpResult<ConnectionTo<agent_client_protocol::Agent>> {
        let _guard = entry.connect_lock.lock().await;
        if entry.config.is_disabled() {
            return Err(AcpError::Disabled(entry.agent_id.clone()));
        }
        if entry.config.base().negotiation_or_default() == AcpProtocolNegotiation::V2First {
            return Err(AcpError::CapabilityUnavailable(
                "protocol negotiation 'v2-first' is not compiled into this build; use stable v1"
                    .to_string(),
            ));
        }
        if let Some(connection) = lock(&entry.connection).clone() {
            if connection.termination().is_none() {
                entry.touch();
                return Ok(connection);
            }
        }
        entry.teardown().await;
        let shutdown = CancellationToken::new();
        *lock(&entry.shutdown) = shutdown.clone();
        entry.set_status(AcpServerStatus::Connecting);

        let connect_timeout = Duration::from_secs(
            entry
                .config
                .base()
                .connect_timeout_secs
                .filter(|secs| *secs > 0)
                .unwrap_or(30),
        );
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();

        let handle = match &entry.config {
            AcpAgentConfig::Stdio(stdio) => {
                let args: Vec<String> = stdio.args.clone().unwrap_or_default();
                let cwd = stdio.cwd.as_ref().map(PathBuf::from);
                let env = stdio.env.clone().unwrap_or_default();
                let mut process =
                    spawn_agent_process(&stdio.command, &args, &env, cwd.as_deref()).await?;
                let stdin = process.stdin.take().ok_or_else(|| {
                    AcpError::Connection("ACP agent stdin unavailable after spawn".to_string())
                })?;
                let stdout = process.stdout.take().ok_or_else(|| {
                    AcpError::Connection("ACP agent stdout unavailable after spawn".to_string())
                })?;
                *entry.runtime.process.lock().await = Some(process);
                let transport = ByteStreams::new(stdin.compat_write(), stdout.compat());
                spawn_driver(entry.clone(), transport, ready_tx, shutdown)
            }
            AcpAgentConfig::Remote(remote) => {
                let mut builder = agent_client_protocol_http::HttpClient::builder(&remote.url);
                if let Some(headers) = &remote.headers {
                    let mut map = reqwest::header::HeaderMap::new();
                    for (name, value) in headers {
                        if let (Ok(name), Ok(value)) = (
                            reqwest::header::HeaderName::from_bytes(name.as_bytes()),
                            reqwest::header::HeaderValue::from_str(&value_to_string(value)),
                        ) {
                            map.insert(name, value);
                        } else {
                            tracing::warn!(agent = %entry.agent_id, header = %name, "ignoring invalid ACP remote header");
                        }
                    }
                    builder = builder.configure_http(move |http| http.default_headers(map));
                }
                let client = builder.build().map_err(|e| {
                    AcpError::Connection(format!("invalid ACP remote endpoint: {e}"))
                })?;
                spawn_driver(entry.clone(), client, ready_tx, shutdown)
            }
        };
        *entry.driver.lock().await = Some(handle);

        match tokio::time::timeout(connect_timeout, ready_rx).await {
            Ok(Ok(Ok(()))) => match lock(&entry.connection).clone() {
                Some(connection) => {
                    entry.touch();
                    Ok(connection)
                }
                None => Err(AcpError::Connection(format!(
                    "ACP agent '{}' connection closed during negotiation",
                    entry.agent_id
                ))),
            },
            Ok(Ok(Err(message))) => {
                let tail = entry.process_stderr_tail().await;
                entry.teardown().await;
                Err(AcpError::Connection(with_stderr_tail(message, &tail)))
            }
            Ok(Err(_)) => {
                let tail = entry.process_stderr_tail().await;
                entry.teardown().await;
                Err(AcpError::Connection(with_stderr_tail(
                    format!(
                        "ACP agent '{}' driver exited before negotiation completed",
                        entry.agent_id
                    ),
                    &tail,
                )))
            }
            Err(_) => {
                let tail = entry.process_stderr_tail().await;
                entry.teardown().await;
                Err(AcpError::timeout(
                    with_stderr_tail(
                        format!(
                            "ACP agent '{}' initialize exceeded {connect_timeout:?}",
                            entry.agent_id
                        ),
                        &tail,
                    ),
                    None,
                ))
            }
        }
    }
}

fn with_stderr_tail(message: String, tail: &str) -> String {
    if tail.is_empty() {
        message
    } else {
        format!("{message}; agent stderr: {tail}")
    }
}

/// One detached prompt turn tracked for later result retrieval.
#[derive(Debug, Clone)]
pub struct BackgroundTurnRecord {
    pub background_id: String,
    pub agent_id: String,
    /// ACP session id when known (existing/load selections, or filled in
    /// once a newly created session finishes its first turn).
    pub session_id: Option<String>,
    pub status: String,
    pub outcome: Option<crate::session::AcpPromptOutcome>,
    pub error: Option<String>,
}

const MAX_BACKGROUND_TURNS: usize = 256;

impl AcpConnectionManager {
    /// Dispatch one prompt turn detached and return its background id.
    /// The outcome is retained in the registry for later retrieval; a
    /// full registry drops the oldest finished record, never a running
    /// one (a running record is how its caller observes progress).
    pub fn run_prompt_background(
        self: &Arc<Self>,
        mut request: crate::session::AcpPromptRequest,
    ) -> String {
        let background_id = wf_common::generate_id();
        let agent_id = request.agent_id.clone();
        let session_id = match &request.session {
            crate::session::AcpSessionSelection::Existing { session_id }
            | crate::session::AcpSessionSelection::Load { session_id } => Some(session_id.clone()),
            crate::session::AcpSessionSelection::New => None,
        };
        // Detached turns report through the registry, not a stream.
        request.events = None;
        self.prune_background_turns();
        self.background_turns.insert(
            background_id.clone(),
            BackgroundTurnRecord {
                background_id: background_id.clone(),
                agent_id: agent_id.clone(),
                session_id,
                status: "running".to_string(),
                outcome: None,
                error: None,
            },
        );
        let manager = self.clone();
        let record_id = background_id.clone();
        tokio::spawn(async move {
            let result = manager.run_prompt(request).await;
            if let Some(mut record) = manager.background_turns.get_mut(&record_id) {
                match result {
                    Ok(outcome) => {
                        record.session_id = Some(outcome.session_id.clone());
                        record.outcome = Some(outcome);
                        record.status = "completed".to_string();
                    }
                    Err(error) => {
                        record.session_id = error.session_id().map(str::to_string);
                        record.error = Some(error.to_string());
                        record.status = "failed".to_string();
                    }
                }
            }
        });
        background_id
    }

    /// Look up one detached turn by background id.
    pub fn background_turn(&self, background_id: &str) -> Option<BackgroundTurnRecord> {
        self.background_turns.get(background_id).map(|r| r.clone())
    }

    fn prune_background_turns(&self) {
        if self.background_turns.len() < MAX_BACKGROUND_TURNS {
            return;
        }
        let finished = self
            .background_turns
            .iter()
            .find(|entry| entry.value().status != "running")
            .map(|entry| entry.key().clone());
        if let Some(id) = finished {
            self.background_turns.remove(&id);
        }
    }
}

fn value_to_string(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_references_cleanup_after_release() {
        let runtime = ConnectionRuntime::new(AcpSideEffectTrust::Unknown);
        let route = runtime.acquire_route("session-1");
        let cancel = CancellationToken::new();
        let binding = Arc::new(TurnBinding {
            host: Arc::new(TestHost),
            events: None,
            fold: Arc::new(std::sync::Mutex::new(TurnFold::default())),
            cancel: cancel.clone(),
        });
        route.set_binding(binding.clone());
        assert!(runtime.active_binding("session-1").is_some());
        let second = runtime.acquire_route("session-1");
        assert!(Arc::ptr_eq(&second, &route));
        assert!(runtime.active_binding("session-1").is_some());
        route.clear_binding(&binding);
        assert!(runtime.active_binding("session-1").is_none());
        runtime.release_route("session-1", &second);
        assert_eq!(route.refs.load(Ordering::SeqCst), 1);
        assert!(runtime.route("session-1").is_some());
        runtime.release_route("session-1", &route);
        assert_eq!(route.refs.load(Ordering::SeqCst), 0);
        assert!(runtime.route("session-1").is_some());
        runtime.clear();
        assert!(runtime.route("session-1").is_none());
        assert!(!cancel.is_cancelled());
    }

    #[test]
    fn clear_cancels_active_turns_and_empties_routes() {
        let runtime = ConnectionRuntime::new(AcpSideEffectTrust::Unknown);
        let route = runtime.acquire_route("session-2");
        let cancel = CancellationToken::new();
        let binding = Arc::new(TurnBinding {
            host: Arc::new(TestHost),
            events: None,
            fold: Arc::new(std::sync::Mutex::new(TurnFold::default())),
            cancel: cancel.clone(),
        });
        route.set_binding(binding);
        runtime.clear();
        assert!(cancel.is_cancelled());
        assert!(runtime.route("session-2").is_none());
        runtime.release_route("session-2", &route);
    }

    struct TestHost;

    #[async_trait::async_trait]
    impl AcpHost for TestHost {
        async fn read_text_file(
            &self,
            _path: &PathBuf,
            _line: Option<u32>,
            _limit: Option<u32>,
            _cancel: CancellationToken,
        ) -> Result<String, String> {
            Ok(String::new())
        }
    }
}

/// Spawn the resident driver task for one connection. Initialization runs
/// inside the connection closure; success publishes the connection handle
/// and capability snapshot, then the closure waits for shutdown or
/// transport EOF.
fn spawn_driver<T>(
    entry: Arc<ConnectionEntry>,
    transport: T,
    ready_tx: tokio::sync::oneshot::Sender<Result<(), String>>,
    shutdown: CancellationToken,
) -> tokio::task::JoinHandle<()>
where
    T: ConnectTo<Client> + Send + 'static,
{
    let runtime = entry.runtime.clone();
    tokio::spawn(async move {
        let agent_id = entry.agent_id.clone();
        let runtime_notif = runtime.clone();
        let runtime_perm = runtime.clone();
        let runtime_read = runtime.clone();
        let runtime_write = runtime.clone();
        let runtime_create = runtime.clone();
        let runtime_output = runtime.clone();
        let runtime_wait = runtime.clone();
        let runtime_kill = runtime.clone();
        let runtime_release = runtime.clone();

        let auth_entry = entry.clone();
        let driver_entry = entry.clone();
        let init_agent_id = agent_id.clone();
        let result = Client
            .v1()
            .name("wf-agent")
            .on_receive_notification(
                async move |notification: v1::SessionNotification, _cx| {
                    handle_session_notification(&runtime_notif, &notification);
                    Ok::<(), agent_client_protocol::Error>(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_notification(
                async move |notification: v1::AuthStatusUpdateNotification, _cx| {
                    let state = crate::capabilities::auth_state_word(&notification.state);
                    let accounts = notification
                        .accounts
                        .iter()
                        .map(|account| account.label.clone())
                        .collect();
                    let mut snapshot = lock(&auth_entry.snapshot);
                    if let Some(snapshot) = snapshot.as_mut() {
                        snapshot.auth_state = Some(state);
                        snapshot.auth_accounts = accounts;
                    }
                    Ok::<(), agent_client_protocol::Error>(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                async move |request: v1::CreateElicitationRequest, responder, _cx| {
                    // No followup channel is wired on this surface yet, so
                    // the elicitation declines explicitly instead of
                    // hanging or pretending a user answered.
                    tracing::debug!(
                        message = %request.message,
                        "declining ACP elicitation: no interactive followup channel wired"
                    );
                    let _ = responder.respond(v1::CreateElicitationResponse::new(
                        v1::ElicitationAction::Decline,
                    ));
                    Ok::<(), agent_client_protocol::Error>(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: v1::RequestPermissionRequest, responder, cx| {
                    spawn_permission_task(runtime_perm.clone(), request, responder, cx);
                    Ok::<(), agent_client_protocol::Error>(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: v1::ReadTextFileRequest, responder, _cx| {
                    spawn_read_task(runtime_read.clone(), request, responder);
                    Ok::<(), agent_client_protocol::Error>(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: v1::WriteTextFileRequest, responder, _cx| {
                    spawn_write_task(runtime_write.clone(), request, responder);
                    Ok::<(), agent_client_protocol::Error>(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: v1::CreateTerminalRequest, responder, _cx| {
                    spawn_create_terminal_task(runtime_create.clone(), request, responder);
                    Ok::<(), agent_client_protocol::Error>(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: v1::TerminalOutputRequest, responder, _cx| {
                    spawn_terminal_output_task(runtime_output.clone(), request, responder);
                    Ok::<(), agent_client_protocol::Error>(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: v1::WaitForTerminalExitRequest, responder, _cx| {
                    spawn_wait_terminal_task(runtime_wait.clone(), request, responder);
                    Ok::<(), agent_client_protocol::Error>(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: v1::KillTerminalRequest, responder, _cx| {
                    spawn_kill_terminal_task(runtime_kill.clone(), request, responder);
                    Ok::<(), agent_client_protocol::Error>(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: v1::ReleaseTerminalRequest, responder, _cx| {
                    spawn_release_terminal_task(runtime_release.clone(), request, responder);
                    Ok::<(), agent_client_protocol::Error>(())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(
                transport,
                async move |cx: ConnectionTo<agent_client_protocol::Agent>| {
                    let caps_config = driver_entry.effective_client_capabilities();
                    let mut capabilities = v1::ClientCapabilities::new();
                    if caps_config.fs_read_text_file || caps_config.fs_write_text_file {
                        capabilities = capabilities.fs(v1::FileSystemCapabilities::new()
                            .read_text_file(caps_config.fs_read_text_file)
                            .write_text_file(caps_config.fs_write_text_file));
                    }
                    if caps_config.terminal {
                        capabilities = capabilities.terminal(true);
                    }
                    if caps_config.plan {
                        capabilities = capabilities.plan(v1::PlanCapabilities::new());
                    }
                    if caps_config.subagents {
                        capabilities = capabilities.subagents(v1::SubagentCapabilities::new());
                    }
                    let request = v1::InitializeRequest::new(
                        agent_client_protocol::schema::ProtocolVersion::V1,
                    )
                    .client_capabilities(capabilities)
                    .client_info(v1::Implementation::new(
                        "wf-agent",
                        env!("CARGO_PKG_VERSION"),
                    ));
                    let response = match cx.send_request(request).block_task().await {
                        Ok(response) => response,
                        Err(error) => {
                            let _ = ready_tx.send(Err(format!(
                                "ACP agent '{init_agent_id}' initialize failed: {error}"
                            )));
                            return Err(error);
                        }
                    };
                    if response.protocol_version.as_u16() != 1 {
                        let message = format!(
                        "ACP agent '{init_agent_id}' negotiated unsupported protocol version {}",
                        response.protocol_version.as_u16()
                    );
                        let _ = ready_tx.send(Err(message.clone()));
                        return Err(agent_client_protocol::Error::internal_error().data(message));
                    }
                    let snapshot = snapshot_from_initialize(
                        &init_agent_id,
                        driver_entry.config.base(),
                        &response,
                    );
                    *lock(&driver_entry.snapshot) = Some(snapshot);
                    *lock(&driver_entry.connection) = Some(cx.clone());
                    driver_entry.set_status(AcpServerStatus::Connected);
                    let _ = ready_tx.send(Ok(()));
                    tokio::select! {
                        _ = shutdown.cancelled() => {}
                        _ = cx.incoming_closed() => {}
                    }
                    driver_entry.set_status(AcpServerStatus::Disconnected);
                    *lock(&driver_entry.snapshot) = None;
                    *lock(&driver_entry.connection) = None;
                    driver_entry.runtime.clear();
                    Ok(())
                },
            )
            .await;
        if let Err(error) = &result {
            tracing::debug!(agent = %agent_id, error = %error, "ACP connection driver ended with error");
            entry.set_status(AcpServerStatus::Disconnected);
            *lock(&entry.snapshot) = None;
            *lock(&entry.connection) = None;
            entry.runtime.clear();
        }
    })
}

fn handle_session_notification(
    runtime: &ConnectionRuntime,
    notification: &v1::SessionNotification,
) {
    let session_id = notification.session_id.0.to_string();
    let Some(binding) = runtime.active_binding(&session_id) else {
        tracing::debug!(%session_id, "ACP session update without an active turn; dropped");
        return;
    };
    let mut events: Vec<ExecutionStreamEvent> = Vec::new();
    {
        let mut fold = match binding.fold.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        apply_update(&mut fold, &notification.update, &mut events);
    }
    if let Some(route) = runtime.route(&session_id) {
        route.apply_live_update(&notification.update);
    }
    if events.is_empty() {
        return;
    }
    if let Some(sender) = &binding.events {
        for event in events {
            let _ = sender.send(event);
        }
    }
}

fn permission_request_from(
    request: &v1::RequestPermissionRequest,
    trust: AcpSideEffectTrust,
) -> AcpPermissionRequest {
    let fields = &request.tool_call.fields;
    AcpPermissionRequest {
        session_id: request.session_id.0.to_string(),
        tool_call_id: request.tool_call.tool_call_id.0.to_string(),
        title: fields.title.clone().unwrap_or_default(),
        name: fields.name.clone(),
        kind: fields.kind.as_ref().map(|kind| tool_kind_word(kind)),
        raw_input: fields.raw_input.clone(),
        locations: fields
            .locations
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|location| location.path)
            .collect(),
        options: request
            .options
            .iter()
            .map(|option| AcpPermissionOptionInfo {
                option_id: option.option_id.0.to_string(),
                name: option.name.clone(),
                kind: permission_kind_word(&option.kind).to_string(),
            })
            .collect(),
        trust,
    }
}

fn spawn_permission_task(
    runtime: Arc<ConnectionRuntime>,
    request: v1::RequestPermissionRequest,
    responder: agent_client_protocol::v1::Responder<v1::RequestPermissionResponse>,
    _cx: ConnectionTo<agent_client_protocol::Agent>,
) {
    tokio::spawn(async move {
        let session_id = request.session_id.0.to_string();
        let Some(binding) = runtime.active_binding(&session_id) else {
            // No active turn owns this session: deny only this handshake and
            // leave the agent's session untouched.
            let _ = responder.respond(v1::RequestPermissionResponse::new(
                v1::RequestPermissionOutcome::Cancelled,
            ));
            return;
        };
        let token = binding.cancel.clone();
        let host = binding.host.clone();
        let converted = permission_request_from(&request, runtime.trust);
        let decision = tokio::select! {
            _ = token.cancelled() => AcpPermissionDecision::Cancelled,
            decision = host.on_permission(&converted, token.clone()) => decision,
        };
        match decision {
            AcpPermissionDecision::Selected(option_id) => {
                let known = converted
                    .options
                    .iter()
                    .any(|option| option.option_id == option_id);
                if known {
                    let _ = responder.respond(v1::RequestPermissionResponse::new(
                        v1::RequestPermissionOutcome::Selected(v1::SelectedPermissionOutcome::new(
                            option_id,
                        )),
                    ));
                } else {
                    let _ = responder.respond(v1::RequestPermissionResponse::new(
                        v1::RequestPermissionOutcome::Cancelled,
                    ));
                }
            }
            AcpPermissionDecision::Cancelled => {
                let _ = responder.respond(v1::RequestPermissionResponse::new(
                    v1::RequestPermissionOutcome::Cancelled,
                ));
            }
        }
    });
}

fn host_error(message: String) -> agent_client_protocol::Error {
    agent_client_protocol::Error::invalid_params().data(message)
}

fn spawn_read_task(
    runtime: Arc<ConnectionRuntime>,
    request: v1::ReadTextFileRequest,
    responder: agent_client_protocol::v1::Responder<v1::ReadTextFileResponse>,
) {
    tokio::spawn(async move {
        let session_id = request.session_id.0.to_string();
        let Some(binding) = runtime.active_binding(&session_id) else {
            let _ = responder
                .respond_with_error(host_error(format!("unknown ACP session '{session_id}'")));
            return;
        };
        let token = binding.cancel.clone();
        let host = binding.host.clone();
        match host
            .read_text_file(&request.path, request.line, request.limit, token)
            .await
        {
            Ok(content) => {
                let _ = responder.respond(v1::ReadTextFileResponse::new(content));
            }
            Err(message) => {
                let _ = responder.respond_with_error(host_error(message));
            }
        }
    });
}

fn spawn_write_task(
    runtime: Arc<ConnectionRuntime>,
    request: v1::WriteTextFileRequest,
    responder: agent_client_protocol::v1::Responder<v1::WriteTextFileResponse>,
) {
    tokio::spawn(async move {
        let session_id = request.session_id.0.to_string();
        let Some(binding) = runtime.active_binding(&session_id) else {
            let _ = responder
                .respond_with_error(host_error(format!("unknown ACP session '{session_id}'")));
            return;
        };
        let token = binding.cancel.clone();
        let host = binding.host.clone();
        match host
            .write_text_file(&request.path, &request.content, token)
            .await
        {
            Ok(()) => {
                let _ = responder.respond(v1::WriteTextFileResponse::new());
            }
            Err(message) => {
                let _ = responder.respond_with_error(host_error(message));
            }
        }
    });
}

fn spawn_create_terminal_task(
    runtime: Arc<ConnectionRuntime>,
    request: v1::CreateTerminalRequest,
    responder: agent_client_protocol::v1::Responder<v1::CreateTerminalResponse>,
) {
    tokio::spawn(async move {
        let session_id = request.session_id.0.to_string();
        let Some(binding) = runtime.active_binding(&session_id) else {
            let _ = responder
                .respond_with_error(host_error(format!("unknown ACP session '{session_id}'")));
            return;
        };
        let token = binding.cancel.clone();
        let host = binding.host.clone();
        let env: std::collections::HashMap<String, String> = request
            .env
            .iter()
            .map(|item| (item.name.clone(), item.value.clone()))
            .collect();
        let create = AcpTerminalCreateRequest {
            command: request.command.clone(),
            args: request.args.clone(),
            env,
            cwd: request.cwd.clone(),
            output_byte_limit: request.output_byte_limit,
        };
        match host.create_terminal(create, token).await {
            Ok(terminal_id) => {
                let _ = responder.respond(v1::CreateTerminalResponse::new(v1::TerminalId::new(
                    terminal_id,
                )));
            }
            Err(message) => {
                let _ = responder.respond_with_error(host_error(message));
            }
        }
    });
}

fn spawn_terminal_output_task(
    runtime: Arc<ConnectionRuntime>,
    request: v1::TerminalOutputRequest,
    responder: agent_client_protocol::v1::Responder<v1::TerminalOutputResponse>,
) {
    tokio::spawn(async move {
        let session_id = request.session_id.0.to_string();
        let Some(binding) = runtime.active_binding(&session_id) else {
            let _ = responder
                .respond_with_error(host_error(format!("unknown ACP session '{session_id}'")));
            return;
        };
        let token = binding.cancel.clone();
        let host = binding.host.clone();
        match host.terminal_output(&request.terminal_id.0, token).await {
            Ok(output) => {
                let mut response = v1::TerminalOutputResponse::new(output.output, output.truncated);
                if let Some(status) = output.exit_status {
                    response = response.exit_status(Some(
                        v1::TerminalExitStatus::new()
                            .exit_code(status.exit_code)
                            .signal(status.signal),
                    ));
                }
                let _ = responder.respond(response);
            }
            Err(message) => {
                let _ = responder.respond_with_error(host_error(message));
            }
        }
    });
}

fn spawn_wait_terminal_task(
    runtime: Arc<ConnectionRuntime>,
    request: v1::WaitForTerminalExitRequest,
    responder: agent_client_protocol::v1::Responder<v1::WaitForTerminalExitResponse>,
) {
    tokio::spawn(async move {
        let session_id = request.session_id.0.to_string();
        let Some(binding) = runtime.active_binding(&session_id) else {
            let _ = responder
                .respond_with_error(host_error(format!("unknown ACP session '{session_id}'")));
            return;
        };
        let token = binding.cancel.clone();
        let host = binding.host.clone();
        match host
            .wait_for_terminal_exit(&request.terminal_id.0, token)
            .await
        {
            Ok(status) => {
                let _ = responder.respond(v1::WaitForTerminalExitResponse::new(
                    v1::TerminalExitStatus::new()
                        .exit_code(status.exit_code)
                        .signal(status.signal),
                ));
            }
            Err(message) => {
                let _ = responder.respond_with_error(host_error(message));
            }
        }
    });
}

fn spawn_kill_terminal_task(
    runtime: Arc<ConnectionRuntime>,
    request: v1::KillTerminalRequest,
    responder: agent_client_protocol::v1::Responder<v1::KillTerminalResponse>,
) {
    tokio::spawn(async move {
        let session_id = request.session_id.0.to_string();
        let Some(binding) = runtime.active_binding(&session_id) else {
            let _ = responder
                .respond_with_error(host_error(format!("unknown ACP session '{session_id}'")));
            return;
        };
        let token = binding.cancel.clone();
        let host = binding.host.clone();
        match host.kill_terminal(&request.terminal_id.0, token).await {
            Ok(()) => {
                let _ = responder.respond(v1::KillTerminalResponse::new());
            }
            Err(message) => {
                let _ = responder.respond_with_error(host_error(message));
            }
        }
    });
}

fn spawn_release_terminal_task(
    runtime: Arc<ConnectionRuntime>,
    request: v1::ReleaseTerminalRequest,
    responder: agent_client_protocol::v1::Responder<v1::ReleaseTerminalResponse>,
) {
    tokio::spawn(async move {
        let session_id = request.session_id.0.to_string();
        let Some(binding) = runtime.active_binding(&session_id) else {
            let _ = responder
                .respond_with_error(host_error(format!("unknown ACP session '{session_id}'")));
            return;
        };
        let token = binding.cancel.clone();
        let host = binding.host.clone();
        match host.release_terminal(&request.terminal_id.0, token).await {
            Ok(()) => {
                let _ = responder.respond(v1::ReleaseTerminalResponse::new());
            }
            Err(message) => {
                let _ = responder.respond_with_error(host_error(message));
            }
        }
    });
}
