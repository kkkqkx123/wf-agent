//! Pooled language-server sessions.
//!
//! One session exists per `(project_id, server_id, root)` triple: a
//! polyglot repository gets a rust-analyzer at the Cargo workspace root
//! and a TypeScript server at its package root without either stepping
//! on the other, and nested projects keep their own instances. The
//! manager owns process lifecycle (spawn on first use, shutdown on
//! server stop), document tracking for crash replay, the diagnostics
//! snapshot, and forwarding of server-to-client requests to the one
//! attached IDE client.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot, Mutex as TokioMutex};
use wf_common::now;
use wf_lsp::connection::{LspConnection, DEFAULT_REQUEST_TIMEOUT};
use wf_lsp::diagnostics::{parse_publish, DiagnosticEntry, DiagnosticsStore};
use wf_lsp::document::DocumentRegistry;
use wf_lsp::error::LspError;
use wf_lsp::jsonrpc::RequestId;
use wf_lsp::servers::{language_id_for_path, resolve_server, ServerConfig};
use wf_lsp::settings::{load_and_merge, LspSettings};

use super::uri;
use crate::infra::error::ApiErrorCategory;
use crate::ApiError;

pub type LspApiResult<T> = Result<T, LspApiError>;

#[derive(Debug, thiserror::Error)]
pub enum LspApiError {
    #[error("LSP session not found: {0}")]
    NotFound(String),
    #[error("workspace is not trusted for language servers: {0}")]
    Untrusted(String),
    #[error("no language server configured: {0}")]
    NotConfigured(String),
    #[error("LSP session conflict: {0}")]
    Conflict(String),
    #[error("language server unavailable: {0}")]
    Unavailable(String),
}

impl From<LspApiError> for ApiError {
    fn from(err: LspApiError) -> Self {
        match err {
            LspApiError::NotFound(id) => ApiError::NotFound {
                entity_type: "LspSession".to_string(),
                id,
            },
            LspApiError::Untrusted(msg) => ApiError::Validation(msg),
            LspApiError::NotConfigured(msg) => {
                ApiError::execution_categorized(msg, ApiErrorCategory::ServiceUnavailable)
            }
            LspApiError::Conflict(msg) => {
                ApiError::execution_categorized(msg, ApiErrorCategory::Conflict)
            }
            LspApiError::Unavailable(msg) => {
                ApiError::execution_categorized(msg, ApiErrorCategory::ServiceUnavailable)
            }
        }
    }
}

impl From<LspError> for LspApiError {
    fn from(err: LspError) -> Self {
        match err {
            LspError::NotConfigured(msg) => LspApiError::NotConfigured(msg),
            LspError::Timeout(msg) => LspApiError::Unavailable(format!("timed out: {msg}")),
            LspError::Connection(msg) => LspApiError::Unavailable(msg),
            LspError::Process(msg) => LspApiError::Unavailable(msg),
            LspError::CapabilityUnavailable(msg) => LspApiError::Conflict(msg),
            other => LspApiError::Unavailable(other.to_string()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LspSessionStatus {
    Starting,
    Ready,
    Exited,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LspSessionInfo {
    pub id: String,
    pub server_id: String,
    pub language_id: String,
    /// Absolute workspace root on the server host.
    pub root: String,
    pub status: LspSessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct EnsureLspSession {
    pub project_id: String,
    /// Request directory (the connection's workspace anchor).
    pub directory: PathBuf,
    /// Owning project root (settings + fallback root).
    pub project_root: PathBuf,
    pub trusted: bool,
    pub language_id: Option<String>,
    /// Workspace-relative file path used for root-marker resolution.
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SessionKey {
    project_id: String,
    server_id: String,
    root: PathBuf,
}

struct LspSession {
    id: String,
    server_id: String,
    language_id: String,
    root: PathBuf,
    config: ServerConfig,
    connection: TokioMutex<Option<Arc<LspConnection>>>,
    initialized: AtomicBool,
    /// The frontend's original initialize parameters, kept so a
    /// restart can re-run the handshake without the client.
    init_params: TokioMutex<Option<Value>>,
    init_result: TokioMutex<Option<Value>>,
    documents: DocumentRegistry,
    diagnostics: DiagnosticsStore,
    /// Client-facing (URI-rewritten) notifications for subscribers.
    client_notifications: broadcast::Sender<Value>,
    /// The attached IDE client's request sink (server requests).
    client_sink: TokioMutex<Option<mpsc::Sender<Value>>>,
    /// Responses owed to server-to-client requests, keyed by wire id.
    pending_client: DashMap<String, oneshot::Sender<LspApiResult<Value>>>,
    next_client_id: AtomicI64,
    pump_task: TokioMutex<Option<tokio::task::JoinHandle<()>>>,
    last_activity: AtomicI64,
}

impl LspSession {
    fn touch(&self) {
        self.last_activity.store(now(), Ordering::Relaxed);
    }

    fn info(&self) -> LspSessionInfo {
        let (status, pid) = match self.connection.try_lock() {
            Ok(guard) => match guard.as_ref() {
                Some(conn) if !conn.is_exited() => {
                    let status = if self.initialized.load(Ordering::SeqCst) {
                        LspSessionStatus::Ready
                    } else {
                        LspSessionStatus::Starting
                    };
                    (status, conn.pid())
                }
                _ => (LspSessionStatus::Exited, None),
            },
            Err(_) => (LspSessionStatus::Starting, None),
        };
        LspSessionInfo {
            id: self.id.clone(),
            server_id: self.server_id.clone(),
            language_id: self.language_id.clone(),
            root: self.root.to_string_lossy().into_owned(),
            status,
            pid,
        }
    }

    async fn connection(&self) -> LspApiResult<Arc<LspConnection>> {
        let guard = self.connection.lock().await;
        guard.clone().ok_or_else(|| {
            LspApiError::Conflict(format!(
                "language server for session {} is not running",
                self.id
            ))
        })
    }
}

pub struct LspManager {
    sessions: DashMap<String, Arc<LspSession>>,
    by_key: DashMap<SessionKey, String>,
    settings_dir: std::sync::RwLock<Option<PathBuf>>,
}

const CLIENT_NOTIFICATION_CAPACITY: usize = 256;
const SERVER_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

impl Default for LspManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LspManager {
    pub fn new() -> Self {
        Self {
            sessions: DashMap::new(),
            by_key: DashMap::new(),
            settings_dir: std::sync::RwLock::new(None),
        }
    }

    /// Remember the settings directory for per-project merges. The
    /// runtime bootstrap sets it once; project files still layer on
    /// top at ensure time.
    pub fn set_settings_dir(&self, dir: Option<PathBuf>) {
        match self.settings_dir.write() {
            Ok(mut guard) => *guard = dir,
            Err(poisoned) => *poisoned.into_inner() = dir,
        }
    }

    fn settings_for(&self, project_root: &Path) -> LspSettings {
        let dir = match self.settings_dir.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        load_and_merge(dir.as_deref(), Some(project_root))
    }

    fn session(&self, id: &str) -> LspApiResult<Arc<LspSession>> {
        self.sessions
            .get(id)
            .map(|entry| Arc::clone(entry.value()))
            .ok_or_else(|| LspApiError::NotFound(id.to_string()))
    }

    /// Ensure a pooled session for the resolved server/root, spawning
    /// the language server on first use. Existing live sessions are
    /// returned as-is; exited ones are restarted in place.
    pub async fn ensure_session(&self, params: EnsureLspSession) -> LspApiResult<LspSessionInfo> {
        if !params.trusted {
            return Err(LspApiError::Untrusted(
                "language servers execute project code and only start in trusted workspaces"
                    .to_string(),
            ));
        }
        let language_id = match params.language_id.as_deref() {
            Some(id) if !id.is_empty() => id.to_string(),
            _ => params
                .path
                .as_deref()
                .and_then(|rel| language_id_for_path(Path::new(rel)))
                .map(str::to_string)
                .ok_or_else(|| {
                    LspApiError::NotConfigured(
                        "no language id supplied and none derivable from the path".to_string(),
                    )
                })?,
        };
        let file_path = match params.path.as_deref() {
            Some(rel) if !rel.is_empty() => params.directory.join(rel),
            _ => params.directory.clone(),
        };
        let settings = self.settings_for(&params.project_root);
        let (config, root) =
            resolve_server(&language_id, &file_path, &params.project_root, &settings).ok_or_else(
                || {
                    LspApiError::NotConfigured(format!(
                        "no language server configured for language '{language_id}'"
                    ))
                },
            )?;
        let key = SessionKey {
            project_id: params.project_id.clone(),
            server_id: config.id.clone(),
            root: root.clone(),
        };
        if let Some(existing_id) = self.by_key.get(&key).map(|e| e.value().clone()) {
            if let Ok(session) = self.session(&existing_id) {
                let info = session.info();
                if info.status != LspSessionStatus::Exited {
                    return Ok(info);
                }
                // Dead process: respawn under the same session id so
                // attached clients keep their websocket.
                self.spawn_into(&session).await?;
                return Ok(session.info());
            }
            self.by_key.remove(&key);
        }

        let id = format!("lsp-{}", wf_common::generate_id());
        let (client_notifications, _) = broadcast::channel(CLIENT_NOTIFICATION_CAPACITY);
        let session = Arc::new(LspSession {
            id: id.clone(),
            server_id: config.id.clone(),
            language_id: language_id.clone(),
            root: root.clone(),
            config: config.clone(),
            connection: TokioMutex::new(None),
            initialized: AtomicBool::new(false),
            init_params: TokioMutex::new(None),
            init_result: TokioMutex::new(None),
            documents: DocumentRegistry::new(),
            diagnostics: DiagnosticsStore::new(),
            client_notifications,
            client_sink: TokioMutex::new(None),
            pending_client: DashMap::new(),
            next_client_id: AtomicI64::new(1),
            pump_task: TokioMutex::new(None),
            last_activity: AtomicI64::new(now()),
        });
        self.by_key.insert(key, id.clone());
        self.sessions.insert(id, Arc::clone(&session));
        if let Err(err) = self.spawn_into(&session).await {
            self.sessions.remove(&session.id);
            return Err(err);
        }
        Ok(session.info())
    }

    /// Spawn (or respawn) the process behind a session and rewire the
    /// notification pump and server-request handler.
    async fn spawn_into(&self, session: &Arc<LspSession>) -> LspApiResult<()> {
        if let Some(task) = session.pump_task.lock().await.take() {
            task.abort();
        }
        session.diagnostics.clear_all();
        let connection = LspConnection::start(
            &session.config.command,
            &session.config.args,
            &session.config.env,
            &session.root,
        )
        .await
        .map_err(LspApiError::from)?;
        let handler_session = Arc::clone(session);
        let handler: wf_lsp::connection::ServerRequestHandler =
            Arc::new(move |method: String, params: Value| {
                let handler_session = Arc::clone(&handler_session);
                Box::pin(
                    async move { handler_session.forward_server_request(method, params).await },
                )
            });
        connection.set_server_request_handler(handler).await;
        *session.connection.lock().await = Some(Arc::clone(&connection));
        session.initialized.store(false, Ordering::SeqCst);

        let root = session.root.clone();
        let pump_session = Arc::clone(session);
        let mut receiver = connection.subscribe();
        let task = tokio::spawn(async move {
            loop {
                match receiver.recv().await {
                    Ok(message) => {
                        pump_session.handle_server_notification(&message, &root);
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, "LSP notification subscriber lagged behind");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        *session.pump_task.lock().await = Some(task);
        Ok(())
    }

    /// Run (or replay the cached) initialize handshake for a session.
    /// Frontend parameters are URI-rewritten and pinned to UTF-16.
    pub async fn initialize(&self, session_id: &str, client_params: Value) -> LspApiResult<Value> {
        let session = self.session(session_id)?;
        session.touch();
        if session.initialized.load(Ordering::SeqCst) {
            if let Some(cached) = session.init_result.lock().await.clone() {
                return Ok(cached);
            }
        }
        let connection = session.connection().await?;
        let mut params = uri::rewrite_to_server(&client_params, &session.root);
        uri::force_utf16_capabilities(&mut params);
        let timeout = Duration::from_secs(session.config.connect_timeout_secs.max(1));
        let result = connection
            .initialize(&params, timeout)
            .await
            .map_err(LspApiError::from)?;
        *session.init_params.lock().await = Some(client_params);
        *session.init_result.lock().await = Some(result.clone());
        session.initialized.store(true, Ordering::SeqCst);
        // Replay tracked documents (restart path; empty on first init).
        for doc in session.documents.snapshot() {
            let _ = self
                .notify(
                    session_id,
                    "textDocument/didOpen",
                    &json!({"textDocument": {
                        "uri": doc.uri,
                        "languageId": doc.language_id,
                        "version": doc.version,
                        "text": doc.text,
                    }}),
                )
                .await;
        }
        Ok(result)
    }

    /// Forward one client request to the language server and rewrite
    /// the result back to browser URIs.
    pub async fn call(
        &self,
        session_id: &str,
        method: &str,
        params: &Value,
    ) -> LspApiResult<Value> {
        let session = self.session(session_id)?;
        session.touch();
        let connection = session.connection().await?;
        let rewritten = uri::rewrite_to_server(params, &session.root);
        let result = connection
            .request(method, &rewritten, DEFAULT_REQUEST_TIMEOUT)
            .await
            .map_err(LspApiError::from)?;
        Ok(uri::rewrite_to_client(&result, &session.root))
    }

    /// Forward one client notification, tracking document state for
    /// replay and diagnostics versioning.
    pub async fn notify(&self, session_id: &str, method: &str, params: &Value) -> LspApiResult<()> {
        let session = self.session(session_id)?;
        session.touch();
        let connection = session.connection().await?;
        self.track_document(&session, method, params);
        let rewritten = uri::rewrite_to_server(params, &session.root);
        connection
            .notify(method, &rewritten)
            .await
            .map_err(LspApiError::from)
    }

    fn track_document(&self, session: &LspSession, method: &str, params: &Value) {
        let uri_of = |value: &Value| -> Option<String> {
            value
                .get("textDocument")
                .and_then(|td| td.get("uri"))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        match method {
            "textDocument/didOpen" => {
                if let (Some(uri), Some(td)) = (uri_of(params), params.get("textDocument")) {
                    session.documents.open(
                        &uri,
                        td.get("languageId").and_then(Value::as_str).unwrap_or(""),
                        td.get("version").and_then(Value::as_i64).unwrap_or(1),
                        td.get("text").and_then(Value::as_str).unwrap_or(""),
                    );
                }
            }
            "textDocument/didChange" => {
                if let (Some(uri), Some(version), Some(changes)) = (
                    uri_of(params),
                    params
                        .get("textDocument")
                        .and_then(|td| td.get("version"))
                        .and_then(Value::as_i64),
                    params.get("contentChanges").and_then(Value::as_array),
                ) {
                    if let Err(err) = session.documents.change(&uri, version, changes) {
                        // The editor stays authoritative; a registry
                        // miss only loses crash-replay fidelity for
                        // this document.
                        tracing::warn!(error = %err, uri = %uri, "LSP document tracking diverged");
                    }
                }
            }
            "textDocument/didClose" => {
                if let Some(uri) = uri_of(params) {
                    session.documents.close(&uri);
                }
            }
            _ => {}
        }
    }

    /// Notify the server that workspace files changed on disk outside
    /// the editor (agent edits, git checkouts). URIs are browser-facing
    /// `wf://` values.
    pub async fn notify_watched_files(
        &self,
        session_id: &str,
        changes: &[(String, u32)],
    ) -> LspApiResult<()> {
        self.session(session_id)?;
        let params = json!({
            "changes": changes
                .iter()
                .map(|(uri, kind)| json!({"uri": uri, "type": kind}))
                .collect::<Vec<_>>()
        });
        self.notify(session_id, "workspace/didChangeWatchedFiles", &params)
            .await
    }

    /// Subscribe to client-facing notifications for a session.
    pub fn subscribe(&self, session_id: &str) -> LspApiResult<broadcast::Receiver<Value>> {
        Ok(self.session(session_id)?.client_notifications.subscribe())
    }

    /// Diagnostics snapshot with browser-facing URIs, sorted by URI.
    pub fn diagnostics(
        &self,
        session_id: &str,
    ) -> LspApiResult<Vec<(String, Vec<DiagnosticEntry>)>> {
        Ok(self.session(session_id)?.diagnostics.snapshot())
    }

    pub fn status(&self, session_id: &str) -> LspApiResult<LspSessionInfo> {
        Ok(self.session(session_id)?.info())
    }

    pub fn list(&self) -> Vec<LspSessionInfo> {
        self.sessions
            .iter()
            .map(|entry| entry.value().info())
            .collect()
    }

    /// Attach the IDE websocket sink that receives server-to-client
    /// requests for this session.
    pub async fn attach_client(&self, session_id: &str, sink: mpsc::Sender<Value>) {
        if let Ok(session) = self.session(session_id) {
            *session.client_sink.lock().await = Some(sink);
        }
    }

    pub async fn detach_client(&self, session_id: &str) {
        if let Ok(session) = self.session(session_id) {
            let mut guard = session.client_sink.lock().await;
            *guard = None;
        }
    }

    /// Deliver a client response to a pending server-to-client request.
    pub fn resolve_client_response(
        &self,
        session_id: &str,
        id: &RequestId,
        outcome: LspApiResult<Value>,
    ) {
        if let Ok(session) = self.session(session_id) {
            if let Some((_, sender)) = session.pending_client.remove(&id.key()) {
                let _ = sender.send(outcome);
            }
        }
    }

    /// Restart the session process: shutdown, respawn, re-initialize
    /// from the cached client parameters and replay open documents.
    pub async fn restart(&self, session_id: &str) -> LspApiResult<LspSessionInfo> {
        let session = self.session(session_id)?;
        if let Some(old) = session.connection.lock().await.take() {
            old.shutdown(DEFAULT_REQUEST_TIMEOUT).await;
        }
        session.initialized.store(false, Ordering::SeqCst);
        *session.init_result.lock().await = None;
        self.spawn_into(&session).await?;
        if let Some(params) = session.init_params.lock().await.clone() {
            self.initialize(session_id, params).await?;
        }
        Ok(session.info())
    }

    /// Stop one session and forget it.
    pub async fn shutdown_session(&self, session_id: &str) {
        if let Some((_, session)) = self.sessions.remove(session_id) {
            self.by_key.retain(|_, id| *id != session_id);
            if let Some(task) = session.pump_task.lock().await.take() {
                task.abort();
            }
            if let Some(connection) = session.connection.lock().await.take() {
                connection.shutdown(DEFAULT_REQUEST_TIMEOUT).await;
            }
        }
    }

    /// Stop every session. Called on host shutdown so no language
    /// server outlives the management server.
    pub async fn shutdown_all(&self) -> usize {
        let ids: Vec<String> = self.sessions.iter().map(|e| e.key().clone()).collect();
        for id in &ids {
            self.shutdown_session(id).await;
        }
        ids.len()
    }

    /// Drop sessions idle past the horizon with no client attached.
    /// Returns how many were reaped; the caller owns pacing.
    pub async fn sweep_idle(&self, idle_timeout: Duration) -> usize {
        let horizon = now() - idle_timeout.as_millis() as i64;
        let mut victims: Vec<String> = Vec::new();
        for entry in self.sessions.iter() {
            let session = entry.value();
            let idle = session.last_activity.load(Ordering::Relaxed) < horizon;
            let attached = matches!(session.client_sink.try_lock(), Ok(g) if g.is_some());
            if idle && !attached {
                victims.push(entry.key().clone());
            }
        }
        for id in &victims {
            self.shutdown_session(id).await;
        }
        victims.len()
    }
}

static LSP_MANAGER: std::sync::OnceLock<LspManager> = std::sync::OnceLock::new();

pub fn global_manager() -> &'static LspManager {
    LSP_MANAGER.get_or_init(LspManager::new)
}

impl LspSession {
    /// One notification from the server: fold diagnostics into the
    /// snapshot, rewrite URIs, and broadcast to attached clients.
    fn handle_server_notification(&self, message: &Value, root: &Path) {
        let rewritten = uri::rewrite_to_client(message, root);
        if rewritten.get("method").and_then(Value::as_str)
            == Some("textDocument/publishDiagnostics")
        {
            if let Some(params) = rewritten.get("params") {
                let (doc_uri, version, entries) = parse_publish(params);
                let current = self.documents.version_of(&doc_uri);
                self.diagnostics.apply(&doc_uri, version, entries, current);
            }
        }
        let _ = self.client_notifications.send(rewritten);
    }

    /// Forward one server-to-client request to the attached IDE client
    /// and await its answer. Wire ids live in a `server-{n}` string
    /// space so they can never collide with client-issued ids.
    async fn forward_server_request(
        self: &Arc<Self>,
        method: String,
        params: Value,
    ) -> Result<Value, LspError> {
        let sink = {
            let guard = self.client_sink.lock().await;
            guard.clone()
        };
        let Some(sink) = sink else {
            return Err(LspError::CapabilityUnavailable(
                "no IDE client attached to answer server requests".to_string(),
            ));
        };
        let raw = self.next_client_id.fetch_add(1, Ordering::SeqCst);
        let wire_id = format!("server-{raw}");
        let request_id = RequestId::Text(wire_id.clone());
        let (sender, receiver) = oneshot::channel();
        self.pending_client.insert(request_id.key(), sender);
        let rewritten = uri::rewrite_to_client(&params, &self.root);
        let message = json!({
            "jsonrpc": "2.0",
            "id": wire_id,
            "method": method,
            "params": rewritten,
        });
        if sink.send(message).await.is_err() {
            self.pending_client.remove(&request_id.key());
            return Err(LspError::connection(
                "IDE client disconnected while a server request was pending",
            ));
        }
        match tokio::time::timeout(SERVER_REQUEST_TIMEOUT, receiver).await {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(api_err))) => Err(LspError::rpc(-32603, api_err.to_string(), None)),
            Ok(Err(_)) => {
                self.pending_client.remove(&request_id.key());
                Err(LspError::connection("IDE client answer channel closed"))
            }
            Err(_) => {
                self.pending_client.remove(&request_id.key());
                Err(LspError::Timeout(format!(
                    "IDE client did not answer server request {method}"
                )))
            }
        }
    }
}
