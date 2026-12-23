//! ACP connection management: per-agent entries with lazy/eager/keep-alive
//! lifecycles, one resident connection driver per entry, and session
//! routing from wire notifications/requests to per-turn hosts.
//!
//! The driver task owns the SDK connection; handlers registered on the
//! builder route by session id into the shared runtime registry and spawn
//! per-request tasks so a human approval wait never blocks dispatch.

use std::path::PathBuf;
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
    AcpAgentConfig, AcpCapabilitySnapshot, AcpProtocolNegotiation, AcpServerLifecycle,
    AcpServerStatus, AcpSettings,
};

use crate::capabilities::snapshot_from_initialize;
use crate::error::{AcpError, AcpResult};
use crate::host::{
    AcpHost, AcpPermissionDecision, AcpPermissionOptionInfo, AcpPermissionRequest,
    AcpTerminalCreateRequest,
};
use crate::mapping::{apply_update, permission_kind_word, tool_kind_word, TurnFold};
use crate::process::{spawn_agent_process, terminate_spawned, SpawnedAgentProcess};

pub(crate) struct SessionRoute {
    pub host: std::sync::Mutex<Arc<dyn AcpHost>>,
    pub events: std::sync::Mutex<Option<mpsc::UnboundedSender<ExecutionStreamEvent>>>,
    pub fold: Arc<std::sync::Mutex<TurnFold>>,
    pub turn_cancel: std::sync::Mutex<CancellationToken>,
    pub prompt_lock: TokioMutex<()>,
}

impl SessionRoute {
    fn new(
        host: Arc<dyn AcpHost>,
        events: Option<mpsc::UnboundedSender<ExecutionStreamEvent>>,
    ) -> Self {
        Self {
            host: std::sync::Mutex::new(host),
            events: std::sync::Mutex::new(events),
            fold: Arc::new(std::sync::Mutex::new(TurnFold::default())),
            turn_cancel: std::sync::Mutex::new(CancellationToken::new()),
            prompt_lock: TokioMutex::new(()),
        }
    }
}

pub(crate) struct ConnectionRuntime {
    pub sessions: DashMap<String, Arc<SessionRoute>>,
    pub process: TokioMutex<Option<SpawnedAgentProcess>>,
}

impl ConnectionRuntime {
    fn new() -> Self {
        Self {
            sessions: DashMap::new(),
            process: TokioMutex::new(None),
        }
    }

    pub(crate) fn route(&self, session_id: &str) -> Option<Arc<SessionRoute>> {
        self.sessions.get(session_id).map(|route| route.clone())
    }

    pub(crate) async fn register_route(
        &self,
        session_id: String,
        host: Arc<dyn AcpHost>,
        events: Option<mpsc::UnboundedSender<ExecutionStreamEvent>>,
    ) -> Arc<SessionRoute> {
        if let Some(existing) = self.sessions.get(&session_id) {
            *lock(&existing.host) = host;
            *lock(&existing.events) = events;
            return existing.clone();
        }
        let route = Arc::new(SessionRoute::new(host, events));
        self.sessions.insert(session_id, route.clone());
        route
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
    status: std::sync::Mutex<AcpServerStatus>,
    snapshot: std::sync::Mutex<Option<AcpCapabilitySnapshot>>,
    connection: std::sync::Mutex<Option<ConnectionTo<agent_client_protocol::Agent>>>,
    runtime: Arc<ConnectionRuntime>,
    connect_lock: TokioMutex<()>,
    driver: TokioMutex<Option<tokio::task::JoinHandle<()>>>,
    shutdown: std::sync::Mutex<CancellationToken>,
    last_activity: std::sync::Mutex<std::time::Instant>,
}

impl ConnectionEntry {
    fn new(agent_id: String, config: AcpAgentConfig) -> Self {
        Self {
            agent_id,
            config,
            status: std::sync::Mutex::new(AcpServerStatus::Disconnected),
            snapshot: std::sync::Mutex::new(None),
            connection: std::sync::Mutex::new(None),
            runtime: Arc::new(ConnectionRuntime::new()),
            connect_lock: TokioMutex::new(()),
            driver: TokioMutex::new(None),
            shutdown: std::sync::Mutex::new(CancellationToken::new()),
            last_activity: std::sync::Mutex::new(std::time::Instant::now()),
        }
    }

    fn set_status(&self, status: AcpServerStatus) {
        *lock(&self.status) = status;
    }

    fn touch(&self) {
        *lock(&self.last_activity) = std::time::Instant::now();
    }

    fn idle_expired(&self) -> bool {
        let idle_secs = self.config.base().idle_timeout_secs.unwrap_or(0);
        idle_secs == 0 || lock(&self.last_activity).elapsed() < Duration::from_secs(idle_secs)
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
        self.set_status(AcpServerStatus::Disconnected);
    }
}

/// Registry of configured external ACP agents and their live connections.
pub struct AcpConnectionManager {
    entries: DashMap<String, Arc<ConnectionEntry>>,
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
        }
    }

    /// Register (or replace) one agent configuration. Eager and keep-alive
    /// entries connect immediately; lazy entries connect on first use.
    pub async fn register(&self, agent_id: impl Into<String>, config: AcpAgentConfig) {
        let agent_id = agent_id.into();
        let entry = Arc::new(ConnectionEntry::new(agent_id.clone(), config));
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

    pub(crate) fn touch(&self, agent_id: &str) {
        if let Some(entry) = self.entries.get(agent_id) {
            entry.touch();
        }
    }

    /// Disconnect one agent and drop its capability snapshot.
    pub async fn disconnect(&self, agent_id: &str) {
        if let Some(entry) = self.entries.get(agent_id) {
            entry.teardown().await;
        }
    }

    /// Shut down every live connection; processes terminate in bounded time.
    pub async fn shutdown(&self) {
        for entry in self.entries.iter() {
            entry.value().teardown().await;
        }
    }

    /// Disconnect agents whose idle timeout expired. Returns their ids.
    pub async fn disconnect_idle(&self) -> Vec<String> {
        let mut disconnected = Vec::new();
        for entry in self.entries.iter() {
            let idle_secs = entry.value().config.base().idle_timeout_secs.unwrap_or(0);
            if idle_secs > 0 && !entry.value().idle_expired() {
                entry.value().teardown().await;
                disconnected.push(entry.key().clone());
            }
        }
        disconnected
    }

    /// Brief live probe: initialize a connection and immediately tear it
    /// down, returning the snapshot. Starts no session and triggers no
    /// authentication flow.
    pub async fn probe(&self, agent_id: &str) -> AcpResult<AcpCapabilitySnapshot> {
        self.ensure_connected(agent_id).await?;
        let snapshot = self.snapshot(agent_id).ok_or_else(|| {
            AcpError::Connection(format!(
                "ACP agent '{agent_id}' negotiation produced no snapshot"
            ))
        })?;
        self.disconnect(agent_id).await;
        Ok(snapshot)
    }

    /// Ensure a live initialized connection exists, connecting lazily on
    /// first use. Returns once the capability snapshot is stored.
    pub async fn ensure_connected(
        &self,
        agent_id: &str,
    ) -> AcpResult<ConnectionTo<agent_client_protocol::Agent>> {
        let entry = self.entry(agent_id)?;
        let _guard = entry.connect_lock.lock().await;
        if entry.config.is_disabled() {
            return Err(AcpError::Disabled(agent_id.to_string()));
        }
        if entry.config.base().negotiation_or_default() == AcpProtocolNegotiation::V2First {
            return Err(AcpError::CapabilityUnavailable(
                "protocol negotiation 'v2-first' is not compiled into this build; use stable v1"
                    .to_string(),
            ));
        }
        if let Some(connection) = lock(&entry.connection).clone() {
            if connection.termination().is_none() && entry.idle_expired() {
                entry.touch();
                return Ok(connection);
            }
        }
        entry.teardown().await;
        entry.runtime.sessions.clear();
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
                entry.teardown().await;
                Err(AcpError::Connection(message))
            }
            Ok(Err(_)) => {
                entry.teardown().await;
                Err(AcpError::Connection(format!(
                    "ACP agent '{}' driver exited before negotiation completed",
                    entry.agent_id
                )))
            }
            Err(_) => {
                entry.teardown().await;
                Err(AcpError::Timeout(format!(
                    "ACP agent '{}' initialize exceeded {connect_timeout:?}",
                    entry.agent_id
                )))
            }
        }
    }
}

fn value_to_string(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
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
                    let capabilities = v1::ClientCapabilities::new()
                        .fs(v1::FileSystemCapabilities::new()
                            .read_text_file(true)
                            .write_text_file(true))
                        .terminal(true)
                        .plan(v1::PlanCapabilities::new())
                        .subagents(v1::SubagentCapabilities::new());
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
                    Ok(())
                },
            )
            .await;
        if let Err(error) = &result {
            tracing::debug!(agent = %agent_id, error = %error, "ACP connection driver ended with error");
            entry.set_status(AcpServerStatus::Disconnected);
            *lock(&entry.snapshot) = None;
            *lock(&entry.connection) = None;
        }
    })
}

fn handle_session_notification(
    runtime: &ConnectionRuntime,
    notification: &v1::SessionNotification,
) {
    let session_id = notification.session_id.0.to_string();
    let Some(route) = runtime.route(&session_id) else {
        tracing::debug!(%session_id, "ACP session update without a registered route; dropped");
        return;
    };
    let mut events: Vec<ExecutionStreamEvent> = Vec::new();
    {
        let mut fold = match route.fold.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        apply_update(&mut fold, &notification.update, &mut events);
    }
    if events.is_empty() {
        return;
    }
    let sender = lock(&route.events).clone();
    if let Some(sender) = sender {
        for event in events {
            let _ = sender.send(event);
        }
    }
}

fn permission_request_from(request: &v1::RequestPermissionRequest) -> AcpPermissionRequest {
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
    }
}

fn spawn_permission_task(
    runtime: Arc<ConnectionRuntime>,
    request: v1::RequestPermissionRequest,
    responder: agent_client_protocol::v1::Responder<v1::RequestPermissionResponse>,
    cx: ConnectionTo<agent_client_protocol::Agent>,
) {
    tokio::spawn(async move {
        let session_id = request.session_id.0.to_string();
        let Some(route) = runtime.route(&session_id) else {
            let _ = cx.send_notification(v1::CancelNotification::new(request.session_id.clone()));
            let _ = responder.respond(v1::RequestPermissionResponse::new(
                v1::RequestPermissionOutcome::Cancelled,
            ));
            return;
        };
        let token = lock(&route.turn_cancel).clone();
        let host = lock(&route.host).clone();
        let converted = permission_request_from(&request);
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
                    let _ = cx
                        .send_notification(v1::CancelNotification::new(request.session_id.clone()));
                    let _ = responder.respond(v1::RequestPermissionResponse::new(
                        v1::RequestPermissionOutcome::Cancelled,
                    ));
                }
            }
            AcpPermissionDecision::Cancelled => {
                let _ =
                    cx.send_notification(v1::CancelNotification::new(request.session_id.clone()));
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
        let Some(route) = runtime.route(&session_id) else {
            let _ = responder
                .respond_with_error(host_error(format!("unknown ACP session '{session_id}'")));
            return;
        };
        let token = lock(&route.turn_cancel).clone();
        let host = lock(&route.host).clone();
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
        let Some(route) = runtime.route(&session_id) else {
            let _ = responder
                .respond_with_error(host_error(format!("unknown ACP session '{session_id}'")));
            return;
        };
        let token = lock(&route.turn_cancel).clone();
        let host = lock(&route.host).clone();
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
        let Some(route) = runtime.route(&session_id) else {
            let _ = responder
                .respond_with_error(host_error(format!("unknown ACP session '{session_id}'")));
            return;
        };
        let token = lock(&route.turn_cancel).clone();
        let host = lock(&route.host).clone();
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
        let Some(route) = runtime.route(&session_id) else {
            let _ = responder
                .respond_with_error(host_error(format!("unknown ACP session '{session_id}'")));
            return;
        };
        let token = lock(&route.turn_cancel).clone();
        let host = lock(&route.host).clone();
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
        let Some(route) = runtime.route(&session_id) else {
            let _ = responder
                .respond_with_error(host_error(format!("unknown ACP session '{session_id}'")));
            return;
        };
        let token = lock(&route.turn_cancel).clone();
        let host = lock(&route.host).clone();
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
        let Some(route) = runtime.route(&session_id) else {
            let _ = responder
                .respond_with_error(host_error(format!("unknown ACP session '{session_id}'")));
            return;
        };
        let token = lock(&route.turn_cancel).clone();
        let host = lock(&route.host).clone();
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
        let Some(route) = runtime.route(&session_id) else {
            let _ = responder
                .respond_with_error(host_error(format!("unknown ACP session '{session_id}'")));
            return;
        };
        let token = lock(&route.turn_cancel).clone();
        let host = lock(&route.host).clone();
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
