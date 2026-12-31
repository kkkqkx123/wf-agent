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

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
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
use wf_lsp::servers::{
    language_id_for_path, probe_servers, resolve_server, ServerConfig, ServerProbe,
};
use wf_lsp::settings::{load_and_merge, LspSettings};

use super::encoding;
use super::uri;
use super::watch::RootWatcher;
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
    pub project_id: String,
    pub server_id: String,
    pub language_id: String,
    /// Absolute workspace root on the server host.
    pub root: String,
    pub status: LspSessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// Aggregate status for health surfaces: every configured server's
/// binary probe plus every live pooled session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LspStatusView {
    pub servers: Vec<ServerProbe>,
    pub sessions: Vec<LspSessionInfo>,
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
    project_id: String,
    server_id: String,
    language_id: String,
    root: PathBuf,
    /// Connection directory the browser anchors relative paths
    /// at. Document URI translation uses this base; `root` is
    /// the marked workspace root pinned into initialize.
    doc_base: PathBuf,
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
    client_sink: TokioMutex<Option<(String, mpsc::Sender<Value>)>>,
    /// Serializes initialize handshakes for this session.
    init_lock: TokioMutex<()>,
    /// Glob patterns the server registered for
    /// `workspace/didChangeWatchedFiles`, by registration id.
    /// Empty means no dynamic registration: report everything.
    watch_patterns: std::sync::RwLock<HashMap<String, Vec<String>>>,
    /// Responses owed to server-to-client requests, keyed by wire id.
    pending_client: DashMap<String, oneshot::Sender<LspApiResult<Value>>>,
    next_client_id: AtomicI64,
    pump_task: TokioMutex<Option<tokio::task::JoinHandle<()>>>,
    last_activity: AtomicI64,
    /// Encoding negotiated at initialize (`utf-16` until a utf-8
    /// negotiation is recorded). Translation only activates for utf-8.
    negotiated_encoding: std::sync::Mutex<String>,
    /// Filesystem watcher for this session root, when started.
    file_watcher: TokioMutex<Option<RootWatcher>>,
    /// Shared event bus sink, refreshed at every spawn from the
    /// manager's configured bus.
    event_bus: std::sync::RwLock<Option<Arc<wf_core::EventBus>>>,
}

impl LspSession {
    fn touch(&self) {
        self.last_activity.store(now(), Ordering::Relaxed);
    }

    fn is_utf8(&self) -> bool {
        match self.negotiated_encoding.lock() {
            Ok(guard) => guard.as_str() == "utf-8",
            Err(poisoned) => poisoned.into_inner().as_str() == "utf-8",
        }
    }

    fn set_negotiated_encoding(&self, encoding: &str) {
        let mut guard = match self.negotiated_encoding.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *guard = encoding.to_string();
    }

    /// Publish one lifecycle/diagnostics transition on the shared bus
    /// when a bus was injected at bootstrap. Observable only: a
    /// missing or failing bus never affects session behavior.
    fn publish_event(
        &self,
        event_type: wf_types::events::EventType,
        event_name: &str,
        mut metadata: HashMap<String, Value>,
    ) {
        let bus = match self.event_bus.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        let Some(bus) = bus else { return };
        metadata.insert("session_id".to_string(), json!(self.id));
        metadata.insert("server_id".to_string(), json!(self.server_id));
        metadata.insert("language_id".to_string(), json!(self.language_id));
        metadata.insert(
            "root".to_string(),
            json!(self.root.to_string_lossy().into_owned()),
        );
        let _ = bus.publish(wf_types::events::BaseEvent {
            id: wf_types::Id::new(),
            r#type: event_type,
            timestamp: now(),
            workflow_id: None,
            execution_id: None,
            agent_loop_id: None,
            event_name: Some(event_name.to_string()),
            metadata: Some(metadata),
        });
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
            project_id: self.project_id.clone(),
            server_id: self.server_id.clone(),
            language_id: self.language_id.clone(),
            root: self.root.to_string_lossy().into_owned(),
            status,
            pid,
        }
    }

    /// Forward one watched-files batch to this session's server.
    /// Paths arrive browser-facing (`wf://`) from the watcher.
    /// When the server registered dynamic watch patterns, only
    /// matching paths are reported.
    async fn notify_watched_files(&self, changes: &[(String, u32)]) -> LspApiResult<()> {
        self.touch();
        let connection = self.connection().await?;
        let patterns: Vec<String> = {
            let guard = match self.watch_patterns.read() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.values().flatten().cloned().collect()
        };
        let changes: Vec<(String, u32)> = if patterns.is_empty() {
            changes.to_vec()
        } else {
            changes
                .iter()
                .filter(|(watched_uri, _)| {
                    uri::path_from_wf_uri(watched_uri, &self.doc_base)
                        .is_some_and(|path| super::watch::matches_any_pattern(&patterns, &path))
                })
                .cloned()
                .collect()
        };
        if changes.is_empty() {
            return Ok(());
        }
        let params = json!({
            "changes": changes
                .iter()
                .map(|(watched_uri, kind)| json!({"uri": watched_uri, "type": kind}))
                .collect::<Vec<_>>()
        });
        let rewritten = uri::rewrite_to_server(&params, &self.doc_base, &self.root);
        connection
            .notify("workspace/didChangeWatchedFiles", &rewritten)
            .await
            .map_err(LspApiError::from)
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
    ensure_locks: DashMap<String, Arc<TokioMutex<()>>>,
    sessions: DashMap<String, Arc<LspSession>>,
    by_key: DashMap<SessionKey, String>,
    settings_dir: std::sync::RwLock<Option<PathBuf>>,
    event_bus: std::sync::RwLock<Option<Arc<wf_core::EventBus>>>,
    /// Global live-session budget; zero means unlimited.
    max_sessions: AtomicUsize,
}

const CLIENT_NOTIFICATION_CAPACITY: usize = 256;
const SERVER_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Build the spawn-time sandbox hook for a server entry. Only the
/// built-in language-server profile names are recognized. An
/// unrecognized name is a configuration error and fails the spawn:
/// silently running unsandboxed would turn a typo into a policy
/// bypass, so the operator must fix the entry instead.
fn sandbox_hook_for(config: &ServerConfig) -> Result<Option<wf_lsp::process::SandboxHook>, String> {
    Ok(match config.sandbox_profile.as_deref() {
        None => None,
        Some(wf_sandbox::lsp_profile::LSP_PROFILE_NAME) => Some(Arc::new(|cmd, cwd| {
            wf_sandbox::lsp_profile::apply_lsp_profile(cmd, cwd)
        })),
        Some(wf_sandbox::lsp_profile::LSP_CONFINED_PROFILE_NAME) => Some(Arc::new(|cmd, cwd| {
            wf_sandbox::lsp_profile::apply_lsp_confined_profile(cmd, cwd)
        })),
        Some(other) => {
            return Err(format!(
                "unknown LSP sandbox profile '{other}' for server {}",
                config.id
            ));
        }
    })
}

impl Default for LspManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LspManager {
    pub fn new() -> Self {
        Self {
            ensure_locks: DashMap::new(),
            sessions: DashMap::new(),
            by_key: DashMap::new(),
            settings_dir: std::sync::RwLock::new(None),
            event_bus: std::sync::RwLock::new(None),
            max_sessions: AtomicUsize::new(0),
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

    /// Inject the shared event bus used for lifecycle and diagnostics
    /// transitions. Called once at bootstrap; sessions pick the bus
    /// up at spawn time.
    pub fn set_event_bus(&self, bus: Option<Arc<wf_core::EventBus>>) {
        match self.event_bus.write() {
            Ok(mut guard) => *guard = bus,
            Err(poisoned) => *poisoned.into_inner() = bus,
        }
    }

    fn event_bus(&self) -> Option<Arc<wf_core::EventBus>> {
        match self.event_bus.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Cap the number of live pooled sessions (zero = unlimited).
    /// Enforced when creating a new session; pooled hits are exempt.
    pub fn set_max_sessions(&self, max: usize) {
        self.max_sessions.store(max, Ordering::SeqCst);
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
        // Serialize creation per key (across the spawn await) so
        // concurrent ensures from several clients cannot double-
        // spawn one session and orphan a process each.
        let lock_key = format!(
            "{}\n{}\n{}",
            key.project_id,
            key.server_id,
            key.root.display()
        );
        let key_lock = self
            .ensure_locks
            .entry(lock_key)
            .or_insert_with(|| Arc::new(TokioMutex::new(())))
            .clone();
        let _key_guard = key_lock.lock().await;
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

        let budget = self.max_sessions.load(Ordering::SeqCst);
        if budget > 0 && self.sessions.len() >= budget {
            return Err(LspApiError::Conflict(format!(
                "LSP session budget exceeded: {budget} sessions already running"
            )));
        }
        let id = format!("lsp-{}", wf_common::generate_id());
        let (client_notifications, _) = broadcast::channel(CLIENT_NOTIFICATION_CAPACITY);
        let session = Arc::new(LspSession {
            id: id.clone(),
            project_id: params.project_id.clone(),
            server_id: config.id.clone(),
            language_id: language_id.clone(),
            root: root.clone(),
            doc_base: params.directory.clone(),
            config: config.clone(),
            connection: TokioMutex::new(None),
            initialized: AtomicBool::new(false),
            init_params: TokioMutex::new(None),
            init_result: TokioMutex::new(None),
            documents: DocumentRegistry::new(),
            diagnostics: DiagnosticsStore::with_limit(config.max_diagnostics_per_uri),
            client_notifications,
            client_sink: TokioMutex::new(None),
            init_lock: TokioMutex::new(()),
            watch_patterns: std::sync::RwLock::new(HashMap::new()),
            pending_client: DashMap::new(),
            next_client_id: AtomicI64::new(1),
            pump_task: TokioMutex::new(None),
            last_activity: AtomicI64::new(now()),
            negotiated_encoding: std::sync::Mutex::new("utf-16".to_string()),
            file_watcher: TokioMutex::new(None),
            event_bus: std::sync::RwLock::new(None),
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
        // Dropping the previous watcher unregisters the native watch
        // and aborts its debounce task before a new one starts.
        let _ = session.file_watcher.lock().await.take();
        session.diagnostics.clear_all();
        session.set_negotiated_encoding("utf-16");
        match session.event_bus.write() {
            Ok(mut guard) => *guard = self.event_bus(),
            Err(poisoned) => *poisoned.into_inner() = self.event_bus(),
        }
        let sandbox_hook = sandbox_hook_for(&session.config)
            .map_err(|message| LspApiError::Unavailable(message))?;
        // A fresh process has no negotiated state and no dynamic
        // watch registrations; the next initialize replays both.
        *session.init_result.lock().await = None;
        match session.watch_patterns.write() {
            Ok(mut guard) => guard.clear(),
            Err(poisoned) => poisoned.into_inner().clear(),
        }
        let connection = LspConnection::start(
            &session.config.command,
            &session.config.args,
            &session.config.env,
            &session.root,
            sandbox_hook,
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

        let root = session.doc_base.clone();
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

        // Watch the session root for external edits (agent writes, VCS
        // operations) that the editor never reports. Failure to watch
        // degrades to the pre-existing stale-diagnostics behavior.
        let watched_session = Arc::clone(session);
        let watched_root = session.root.clone();
        let report_root = session.doc_base.clone();
        match RootWatcher::start(&watched_root, &report_root, move |changes| {
            let watched_session = Arc::clone(&watched_session);
            tokio::spawn(async move {
                if let Err(err) = watched_session.notify_watched_files(&changes).await {
                    tracing::debug!(error = %err, "LSP watched-files notification failed");
                }
            });
        }) {
            Ok(watcher) => {
                *session.file_watcher.lock().await = Some(watcher);
            }
            Err(err) => {
                tracing::warn!(error = %err, root = %watched_root.display(), "LSP file watcher unavailable");
            }
        }
        let mut metadata = HashMap::new();
        if let Some(pid) = connection.pid() {
            metadata.insert("pid".to_string(), json!(pid));
        }
        session.publish_event(
            wf_types::events::EventType::LspServerStarted,
            "lsp.server_started",
            metadata,
        );
        Ok(())
    }

    /// Run (or replay the cached) initialize handshake for a session.
    /// Frontend parameters are URI-rewritten, offered the entry's
    /// position encodings, and enriched with the entry's
    /// initialization options when the client supplied none.
    pub async fn initialize(&self, session_id: &str, client_params: Value) -> LspApiResult<Value> {
        let session = self.session(session_id)?;
        session.touch();
        // One handshake at a time per session: concurrent clients
        // (second tab, reconnect race) queue here and then observe
        // the cached result instead of double-initializing.
        let _init_guard = session.init_lock.lock().await;
        // A crashed process under a live session is respawned in
        // place so a reconnecting client re-handshakes against a
        // running server; documents replay below.
        let current = session.connection.lock().await.clone();
        if let Some(connection) = current.as_ref() {
            if connection.is_exited() {
                session.initialized.store(false, Ordering::SeqCst);
                self.spawn_into(&session).await?;
            }
        }
        if session.initialized.load(Ordering::SeqCst) {
            if let Some(cached) = session.init_result.lock().await.clone() {
                return Ok(cached);
            }
        }
        let connection = session.connection().await?;
        let mut params = uri::rewrite_to_server(&client_params, &session.doc_base, &session.root);
        if params.get("initializationOptions").is_none() {
            if let Some(options) = &session.config.initialization_options {
                params["initializationOptions"] = options.clone();
            }
        }
        uri::apply_position_encodings(&mut params, &session.config.offered_position_encodings());
        let timeout = Duration::from_secs(session.config.connect_timeout_secs.max(1));
        let result = connection
            .initialize(&params, timeout)
            .await
            .map_err(LspApiError::from)?;
        session.set_negotiated_encoding(&connection.position_encoding());
        if session.is_utf8() {
            tracing::info!(
                session = %session.id,
                server = %session.server_id,
                "language server negotiated utf-8 positions; bridge translation active"
            );
        }
        *session.init_params.lock().await = Some(client_params);
        *session.init_result.lock().await = Some(result.clone());
        session.initialized.store(true, Ordering::SeqCst);
        // Servers that read settings via didChangeConfiguration
        // (in addition to, or instead of, configuration queries)
        // get the entry's settings right after the handshake.
        if let Some(settings) = &session.config.settings {
            let params = uri::rewrite_to_server(
                &json!({"settings": settings}),
                &session.doc_base,
                &session.root,
            );
            if let Err(err) = connection
                .notify("workspace/didChangeConfiguration", &params)
                .await
            {
                tracing::debug!(error = %err, server = %session.server_id, "LSP settings notification failed");
            }
        }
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
        // Command allowlist: a server that declared an
        // executeCommandProvider accepts only its listed ids.
        // Servers that never declared one may still receive
        // commands they embedded in results, so absence of the
        // provider is not a rejection.
        if method == "workspace/executeCommand" {
            let caps = connection.server_capabilities();
            if caps.has("executeCommandProvider") {
                let command = params.get("command").and_then(Value::as_str).unwrap_or("");
                if !caps.allows_command(command) {
                    return Err(LspApiError::Conflict(format!(
                        "language server did not declare command '{command}'"
                    )));
                }
            }
        }
        let utf8 = session.is_utf8();
        let request_uri = encoding::document_uri_of(params);
        let outgoing = if utf8 {
            let documents = &session.documents;
            encoding::translate_to_server(params, &|uri: &str| documents.text_of(uri))
        } else {
            params.clone()
        };
        let rewritten = uri::rewrite_to_server(&outgoing, &session.doc_base, &session.root);
        let result = connection
            .request(method, &rewritten, DEFAULT_REQUEST_TIMEOUT)
            .await
            .map_err(LspApiError::from)?;
        let client_result = uri::rewrite_to_client(&result, &session.doc_base);
        if utf8 {
            let documents = &session.documents;
            Ok(encoding::translate_to_client(
                &client_result,
                request_uri.as_deref(),
                &|uri: &str| documents.text_of(uri),
            ))
        } else {
            Ok(client_result)
        }
    }

    /// Forward one client notification, tracking document state for
    /// replay and diagnostics versioning.
    pub async fn notify(&self, session_id: &str, method: &str, params: &Value) -> LspApiResult<()> {
        let session = self.session(session_id)?;
        session.touch();
        let connection = session.connection().await?;
        let utf8 = session.is_utf8();
        // Incremental ranges refer to the pre-change text; capture it
        // before tracking applies the edit. Only needed for utf-8
        // sessions, where the outgoing copy must be recolumned.
        let pre_change_uri = encoding::document_uri_of(params);
        let pre_change_text = if utf8 && method == "textDocument/didChange" {
            pre_change_uri
                .as_deref()
                .and_then(|uri| session.documents.text_of(uri))
        } else {
            None
        };
        self.track_document(&session, method, params);
        // Honor the negotiated sync kind: a server that declared
        // no sync gets no changes; a full-sync server receives
        // the tracked post-change text instead of ranged edits
        // it cannot apply.
        let caps = connection.server_capabilities();
        if method == "textDocument/didChange" && caps.sync == wf_lsp::SyncKind::None {
            // Still tracked above for replay/encoding; nothing to
            // forward to a server that opted out of sync.
            if session.initialized.load(Ordering::SeqCst) {
                return Ok(());
            }
        }
        let mut synced_params;
        let effective_params: &Value =
            if method == "textDocument/didChange" && caps.sync == wf_lsp::SyncKind::Full {
                match pre_change_uri
                    .as_deref()
                    .and_then(|uri| session.documents.text_of(uri))
                {
                    Some(text) => {
                        synced_params = params.clone();
                        synced_params["contentChanges"] = json!([{"text": text}]);
                        &synced_params
                    }
                    None => params,
                }
            } else if method == "textDocument/didSave" && caps.save_include_text {
                let has_text = params.get("text").is_some_and(|text| text.is_string());
                match (has_text, pre_change_uri.as_deref()) {
                    (false, Some(uri)) => match session.documents.text_of(uri) {
                        Some(text) => {
                            synced_params = params.clone();
                            synced_params["text"] = json!(text);
                            &synced_params
                        }
                        None => params,
                    },
                    _ => params,
                }
            } else {
                params
            };
        let outgoing = if utf8 {
            let documents = &session.documents;
            let pre_uri = pre_change_uri.as_deref();
            let pre_text = &pre_change_text;
            encoding::translate_to_server(effective_params, &|uri: &str| {
                if Some(uri) == pre_uri {
                    pre_text.clone()
                } else {
                    documents.text_of(uri)
                }
            })
        } else {
            effective_params.clone()
        };
        let rewritten = uri::rewrite_to_server(&outgoing, &session.doc_base, &session.root);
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
        self.session(session_id)?
            .notify_watched_files(changes)
            .await
    }

    /// Aggregate health view: binary probes for the effective server
    /// table serving `project_root` (global settings only when `None`)
    /// plus every live pooled session.
    pub fn status_view(&self, project_root: Option<&Path>) -> LspStatusView {
        let settings = match project_root {
            Some(root) => self.settings_for(root),
            None => {
                let dir = match self.settings_dir.read() {
                    Ok(guard) => guard.clone(),
                    Err(poisoned) => poisoned.into_inner().clone(),
                };
                load_and_merge(dir.as_deref(), None)
            }
        };
        LspStatusView {
            servers: probe_servers(&settings),
            sessions: self.list(),
        }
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
    /// requests for this session. The client id identifies the
    /// owning socket: the most recent attach wins, and only that
    /// socket's detach may clear the sink.
    pub async fn attach_client(
        &self,
        session_id: &str,
        client_id: &str,
        sink: mpsc::Sender<Value>,
    ) {
        if let Ok(session) = self.session(session_id) {
            *session.client_sink.lock().await = Some((client_id.to_string(), sink));
        }
    }

    pub async fn detach_client(&self, session_id: &str, client_id: &str) {
        if let Ok(session) = self.session(session_id) {
            let mut guard = session.client_sink.lock().await;
            let is_owner = matches!(guard.as_ref(), Some((owner, _)) if owner == client_id);
            if is_owner {
                *guard = None;
            }
        }
    }

    /// Cancel one in-flight client request against the server.
    pub async fn cancel_request(&self, session_id: &str, id: &RequestId) {
        if let Ok(session) = self.session(session_id) {
            if let Ok(connection) = session.connection().await {
                if let Err(err) = connection.cancel_request(id).await {
                    tracing::debug!(error = %err, session = %session_id, "LSP cancel forwarding failed");
                }
            }
        }
    }

    /// Project id owning a session, for transport-layer scope checks.
    pub fn session_project(&self, session_id: &str) -> LspApiResult<String> {
        Ok(self.session(session_id)?.project_id.clone())
    }

    /// Bounded stderr tail of the session's server process, for
    /// failure diagnosis on status surfaces.
    pub async fn stderr_tail(&self, session_id: &str) -> LspApiResult<String> {
        let session = self.session(session_id)?;
        let connection = session.connection().await?;
        Ok(connection.stderr_tail())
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
            // Stop watching first so the final edits of the dying
            // server session are not reported to a closing process.
            let _ = session.file_watcher.lock().await.take();
            if let Some(task) = session.pump_task.lock().await.take() {
                task.abort();
            }
            if let Some(connection) = session.connection.lock().await.take() {
                connection.shutdown(DEFAULT_REQUEST_TIMEOUT).await;
            }
            let mut metadata = HashMap::new();
            metadata.insert("reason".to_string(), json!("shutdown"));
            session.publish_event(
                wf_types::events::EventType::LspServerExited,
                "lsp.server_exited",
                metadata,
            );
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
        let now_ms = now();
        let mut victims: Vec<String> = Vec::new();
        for entry in self.sessions.iter() {
            let session = entry.value();
            // Per-server idle horizons refine the caller's default.
            let effective = session
                .config
                .idle_timeout_secs
                .map(Duration::from_secs)
                .unwrap_or(idle_timeout);
            let horizon = now_ms - effective.as_millis() as i64;
            let idle = session.last_activity.load(Ordering::Relaxed) < horizon;
            // A contended sink lock means an attach/detach is in
            // flight: treat it as attached rather than risk reaping a
            // session a client is adopting right now.
            let attached = match session.client_sink.try_lock() {
                Ok(guard) => guard.is_some(),
                Err(_) => true,
            };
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
    /// On utf-8 sessions positions are converted back to the editor's
    /// UTF-16 columns before storing or broadcasting, so snapshots
    /// and pushes share one encoding.
    fn handle_server_notification(&self, message: &Value, doc_base: &Path) {
        let rewritten = uri::rewrite_to_client(message, doc_base);
        let method_name = rewritten
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_string);
        let message = if self.is_utf8() {
            let documents = &self.documents;
            encoding::translate_to_client(&rewritten, None, &|uri: &str| documents.text_of(uri))
        } else {
            rewritten
        };
        match method_name.as_deref() {
            Some("wf-lsp/serverExited") => {
                self.initialized.store(false, Ordering::SeqCst);
                let mut metadata = HashMap::new();
                metadata.insert("reason".to_string(), json!("process_exited"));
                self.publish_event(
                    wf_types::events::EventType::LspServerExited,
                    "lsp.server_exited",
                    metadata,
                );
            }
            Some("textDocument/publishDiagnostics") => {
                if let Some(params) = message.get("params") {
                    let (doc_uri, version, entries) = parse_publish(params);
                    let count = entries.len();
                    let current = self.documents.version_of(&doc_uri);
                    if self.diagnostics.apply(&doc_uri, version, entries, current) {
                        let mut metadata = HashMap::new();
                        metadata.insert("uri".to_string(), json!(doc_uri));
                        metadata.insert("count".to_string(), json!(count));
                        self.publish_event(
                            wf_types::events::EventType::LspDiagnosticsChanged,
                            "lsp.diagnostics_changed",
                            metadata,
                        );
                    }
                }
            }
            _ => {}
        }
        let _ = self.client_notifications.send(message);
    }

    /// Answer a `workspace/configuration` request from the entry's
    /// settings: one result per item, the section (dotted) walked
    /// into the settings object, null where the section is absent.
    fn configuration_answer(&self, params: &Value) -> Value {
        let settings = self.config.settings.clone().unwrap_or(Value::Null);
        let section_of = |item: &Value| -> Value {
            let section = item.get("section").and_then(Value::as_str).unwrap_or("");
            if section.is_empty() {
                return settings.clone();
            }
            let mut current = &settings;
            for part in section.split('.') {
                match current.get(part) {
                    Some(next) => current = next,
                    None => return Value::Null,
                }
            }
            current.clone()
        };
        let items = params
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Value::Array(items.iter().map(section_of).collect())
    }

    /// Forward one server-to-client request to the attached IDE client
    /// and await its answer. Wire ids live in a `server-{n}` string
    /// space so they can never collide with client-issued ids.
    async fn forward_server_request(
        self: &Arc<Self>,
        method: String,
        params: Value,
    ) -> Result<Value, LspError> {
        // Requests the session itself can answer authoritatively
        // never depend on a browser client being attached (or on
        // which tab happens to hold the sink).
        match method.as_str() {
            "workspace/configuration" => return Ok(self.configuration_answer(&params)),
            "workspace/workspaceFolders" => {
                return Ok(json!([{
                    "uri": uri::file_uri_for_path(&self.root),
                    "name": self.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "workspace".to_string())
                }]));
            }
            "client/registerCapability" => {
                let registrations = super::watch::parse_watch_registrations(&params);
                if !registrations.is_empty() {
                    let mut guard = match self.watch_patterns.write() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    for (id, patterns) in registrations {
                        guard.insert(id, patterns);
                    }
                }
                return Ok(Value::Null);
            }
            "client/unregisterCapability" => {
                let ids = super::watch::parse_unregister_ids(&params);
                if !ids.is_empty() {
                    let mut guard = match self.watch_patterns.write() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    for id in &ids {
                        guard.remove(id);
                    }
                }
                return Ok(Value::Null);
            }
            "window/workDoneProgress/create" => return Ok(Value::Null),
            _ => {}
        }
        let sink = {
            let guard = self.client_sink.lock().await;
            guard.as_ref().map(|(_, sink)| sink.clone())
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
        let rewritten = uri::rewrite_to_client(&params, &self.doc_base);
        let rewritten = if self.is_utf8() {
            let documents = &self.documents;
            encoding::translate_to_client(&rewritten, None, &|uri: &str| documents.text_of(uri))
        } else {
            rewritten
        };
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
            Ok(Ok(Ok(value))) => {
                if self.is_utf8() {
                    let documents = &self.documents;
                    Ok(encoding::translate_to_server(&value, &|uri: &str| {
                        // Client answers carry browser-facing URIs
                        // already; unknown documents pass through.
                        documents.text_of(uri)
                    }))
                } else {
                    Ok(value)
                }
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with_profile(profile: Option<&str>) -> ServerConfig {
        let mut value = json!({"id": "probe", "command": "probe-ls"});
        if let Some(profile) = profile {
            value["sandbox_profile"] = json!(profile);
        }
        serde_json::from_value(value).expect("server config parses")
    }

    #[test]
    fn unknown_sandbox_profile_fails_closed() {
        let config = config_with_profile(Some("bogus-profile"));
        assert!(sandbox_hook_for(&config).is_err());
    }

    #[test]
    fn known_and_absent_profiles_resolve() {
        assert!(sandbox_hook_for(&config_with_profile(None))
            .expect("absent profile ok")
            .is_none());
        assert!(sandbox_hook_for(&config_with_profile(Some(
            wf_sandbox::lsp_profile::LSP_PROFILE_NAME
        )))
        .expect("known profile ok")
        .is_some());
        assert!(sandbox_hook_for(&config_with_profile(Some(
            wf_sandbox::lsp_profile::LSP_CONFINED_PROFILE_NAME
        )))
        .expect("confined profile ok")
        .is_some());
    }
}
