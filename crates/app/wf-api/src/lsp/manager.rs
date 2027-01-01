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
    effective_servers, language_id_for_path, probe_servers_at, resolve_command, resolve_servers,
    ServerConfig, ServerProbe, TrustProbe,
};
use wf_lsp::settings::{load_and_merge, LspSettings};

use super::companion;
use super::encoding;
use super::trust::{self, TrustStore};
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
    #[error("project launch options need trust approval: {0}")]
    ApprovalRequired(String),
    #[error("language servers are disabled for this project: {0}")]
    TrustDisabled(String),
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
            LspApiError::ApprovalRequired(msg) => ApiError::Validation(msg),
            LspApiError::TrustDisabled(msg) => ApiError::Validation(msg),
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
    /// Companion pairing failure reason code, when this session's
    /// server declares a companion that could not be paired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_reason: Option<String>,
}

/// Aggregate status for health surfaces: every configured server's
/// binary probe plus every live pooled session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LspStatusView {
    pub servers: Vec<ServerProbe>,
    pub sessions: Vec<LspSessionInfo>,
}

/// A user trust decision for one project, applied through the
/// trust endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustAction {
    Approve,
    Ignore,
    Disable,
    Enable,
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
    /// Owning project root, retained so the server entry can be
    /// reloaded from project settings at any time.
    project_root: PathBuf,
    /// Live server entry. Replaced in place by configuration reload;
    /// readers snapshot it so no lock is held across awaits.
    config: std::sync::RwLock<ServerConfig>,
    /// Initialization options imposed by companion pairing, when
    /// this session hosts a companion plugin. Reload re-applies
    /// them over the settings-derived entry so a reload cannot
    /// silently drop the pairing.
    desired_init_options: std::sync::RwLock<Option<Value>>,
    /// Whether the running process was spawned with companion
    /// plugin options (the bridge only routes to such targets).
    companion_plugin: AtomicBool,
    /// Last companion pairing failure reason code, surfaced in
    /// session status.
    companion_reason: std::sync::RwLock<Option<String>>,
    /// Shared session indexes so a session can find its companion
    /// target without a back-reference to the manager.
    peers: Arc<DashMap<SessionKey, String>>,
    peer_sessions: Arc<DashMap<String, Arc<LspSession>>>,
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
    /// Attached IDE clients by socket identity; every attached
    /// socket receives server notifications, while server-to-client
    /// requests prefer the document owner recorded here.
    clients: DashMap<String, mpsc::Sender<Value>>,
    /// Most recently attached client, the fallback sink when no
    /// document owner matches a server request.
    last_client: TokioMutex<Option<String>>,
    /// Document URI to owning client id (browser-facing URIs).
    doc_owners: DashMap<String, String>,
    /// Editor-reported saves by document URI (millis), used to
    /// suppress the filesystem watcher's echo of our own writes.
    recent_saves: DashMap<String, i64>,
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
    fn config(&self) -> ServerConfig {
        match self.config.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn set_config(&self, config: ServerConfig) {
        match self.config.write() {
            Ok(mut guard) => *guard = config,
            Err(poisoned) => *poisoned.into_inner() = config,
        }
    }

    fn desired_init_options(&self) -> Option<Value> {
        match self.desired_init_options.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn set_desired_init_options(&self, options: Option<Value>) {
        match self.desired_init_options.write() {
            Ok(mut guard) => *guard = options,
            Err(poisoned) => *poisoned.into_inner() = options,
        }
    }

    fn set_companion_reason(&self, reason: Option<String>) {
        match self.companion_reason.write() {
            Ok(mut guard) => *guard = reason,
            Err(poisoned) => *poisoned.into_inner() = reason,
        }
    }

    fn companion_reason(&self) -> Option<String> {
        match self.companion_reason.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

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
            companion_reason: self.companion_reason(),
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
        let mut changes: Vec<(String, u32)> = if patterns.is_empty() {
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
        // The editor already told the server about its own saves;
        // the watcher echoing the same write would only make the
        // server re-analyze a document it just synced.
        let saved_at = now();
        changes.retain(
            |(changed_uri, _)| match self.recent_saves.get(changed_uri) {
                Some(ts) => saved_at - *ts > RECENT_SAVE_SUPPRESS_MS,
                None => true,
            },
        );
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
    sessions: Arc<DashMap<String, Arc<LspSession>>>,
    by_key: Arc<DashMap<SessionKey, String>>,
    trust_store: std::sync::RwLock<Option<Arc<TrustStore>>>,
    settings_dir: std::sync::RwLock<Option<PathBuf>>,
    event_bus: std::sync::RwLock<Option<Arc<wf_core::EventBus>>>,
    /// Global live-session budget; zero means unlimited.
    max_sessions: AtomicUsize,
}

const CLIENT_NOTIFICATION_CAPACITY: usize = 256;
const SERVER_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Window in which a filesystem change matching an editor-reported
/// save is treated as the watcher's echo of that save.
const RECENT_SAVE_SUPPRESS_MS: i64 = 1500;

/// How a reloaded server entry differs from the live one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfigChange {
    Unchanged,
    /// Only `settings`, idle horizon or diagnostic cap moved; the
    /// live process can absorb the change without a restart.
    SettingsOnly,
    /// A field consumed at spawn or handshake changed; only a
    /// process restart picks it up.
    Relaunch,
}

/// Classify entry drift: fields read at spawn/handshake force a
/// relaunch, settings-shaped fields update in place.
fn classify_config_change(old: &ServerConfig, new: &ServerConfig) -> ConfigChange {
    let launch_changed = old.id != new.id
        || old.language_ids != new.language_ids
        || old.command != new.command
        || old.args != new.args
        || old.env != new.env
        || old.root_markers != new.root_markers
        || old.connect_timeout_secs != new.connect_timeout_secs
        || old.enabled != new.enabled
        || old.position_encodings != new.position_encodings
        || old.sandbox_profile != new.sandbox_profile
        || old.initialization_options != new.initialization_options
        || old.root_pick != new.root_pick;
    if launch_changed {
        return ConfigChange::Relaunch;
    }
    if old.settings != new.settings
        || old.idle_timeout_secs != new.idle_timeout_secs
        || old.max_diagnostics_per_uri != new.max_diagnostics_per_uri
    {
        return ConfigChange::SettingsOnly;
    }
    ConfigChange::Unchanged
}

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
            sessions: Arc::new(DashMap::new()),
            by_key: Arc::new(DashMap::new()),
            trust_store: std::sync::RwLock::new(None),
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
        match self.trust_store.write() {
            Ok(mut guard) => *guard = None,
            Err(poisoned) => *poisoned.into_inner() = None,
        }
    }

    fn settings_dir_path(&self) -> Option<PathBuf> {
        match self.settings_dir.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Trust store for the current settings directory, loaded
    /// lazily and cached until the directory changes.
    fn trust_store(&self) -> Arc<TrustStore> {
        if let Ok(guard) = self.trust_store.read() {
            if let Some(store) = guard.as_ref() {
                return Arc::clone(store);
            }
        }
        let store = Arc::new(TrustStore::load(self.settings_dir_path().as_deref()));
        let mut guard = match self.trust_store.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if guard.is_none() {
            *guard = Some(Arc::clone(&store));
        }
        guard.clone().unwrap_or(store)
    }

    /// The entry for `server_id` as merged from built-ins and the
    /// global layer only — the baseline for project-origination.
    fn global_entry_for(&self, server_id: &str) -> Option<ServerConfig> {
        let global = load_and_merge(self.settings_dir_path().as_deref(), None);
        effective_servers(&global)
            .into_iter()
            .find(|entry| entry.id == server_id)
    }

    /// Gate a launch against the trust store: disabled projects
    /// never launch; project-originated launch faces need a
    /// matching approval. `gate_config` is the settings-derived
    /// entry (companion plugin options are system-imposed and do
    /// not participate in the digest).
    fn trust_gate(&self, project_id: &str, gate_config: &ServerConfig) -> LspApiResult<()> {
        let store = self.trust_store();
        if store.is_disabled(project_id) {
            return Err(LspApiError::TrustDisabled(format!(
                "server '{}' in project '{project_id}'",
                gate_config.id
            )));
        }
        let global = self.global_entry_for(&gate_config.id);
        if !trust::project_originated(gate_config, global.as_ref()) {
            return Ok(());
        }
        let resolved = resolve_command(&gate_config.command, None)
            .map(|path| path.to_string_lossy().into_owned());
        if store.is_approved(project_id, gate_config, resolved.as_deref()) {
            return Ok(());
        }
        let digest = trust::launch_digest(gate_config);
        Err(LspApiError::ApprovalRequired(format!(
            "server '{}' (digest {})",
            gate_config.id,
            &digest[..digest.len().min(12)]
        )))
    }

    /// Trust view for one probe entry in a project scope.
    fn trust_probe_for(&self, project_id: &str, config: &ServerConfig) -> TrustProbe {
        let store = self.trust_store();
        let global = self.global_entry_for(&config.id);
        let originated = trust::project_originated(config, global.as_ref());
        let resolved =
            resolve_command(&config.command, None).map(|path| path.to_string_lossy().into_owned());
        let state = if store.is_disabled(project_id) {
            "disabled"
        } else if !originated {
            "not_required"
        } else if store.is_approved(project_id, config, resolved.as_deref()) {
            "approved"
        } else if store.is_ignored(project_id) {
            "ignored"
        } else {
            "approval_required"
        };
        TrustProbe {
            state: state.to_string(),
            digest: trust::launch_digest(config),
            project_originated: originated,
            args: if originated {
                config.args.clone()
            } else {
                Vec::new()
            },
            env: if originated {
                config.env.clone()
            } else {
                Default::default()
            },
        }
    }

    /// Apply a user trust decision for one server in one project.
    /// Disabling also stops the project's running sessions.
    pub async fn trust_action(
        &self,
        project_id: &str,
        project_root: &Path,
        server_id: &str,
        action: TrustAction,
    ) -> LspApiResult<()> {
        let store = self.trust_store();
        match action {
            TrustAction::Approve => {
                let settings = self.settings_for(project_root);
                let config = effective_servers(&settings)
                    .into_iter()
                    .find(|entry| entry.id == server_id)
                    .ok_or_else(|| {
                        LspApiError::NotConfigured(format!(
                            "no language server configured with id '{server_id}'"
                        ))
                    })?;
                let resolved = resolve_command(&config.command, None)
                    .map(|path| path.to_string_lossy().into_owned());
                store.approve(project_id, &config, resolved.as_deref());
            }
            TrustAction::Ignore => store.ignore(project_id),
            TrustAction::Enable => store.enable(project_id),
            TrustAction::Disable => {
                store.disable(project_id);
                let victims: Vec<String> = self
                    .sessions
                    .iter()
                    .filter(|entry| entry.value().project_id == project_id)
                    .map(|entry| entry.key().clone())
                    .collect();
                for id in &victims {
                    self.shutdown_session(id).await;
                }
            }
        }
        Ok(())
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
        let sessions = self.ensure_sessions(params).await?;
        sessions
            .into_iter()
            .next()
            .ok_or_else(|| LspApiError::NotConfigured("no language server configured".to_string()))
    }

    /// Ensure one pooled session per server entry serving the file,
    /// in effective-table order (first is the preferred server).
    /// Existing sessions get their entry reloaded first: settings-only
    /// drift is pushed to the live process, launch drift restarts it
    /// under the same session id so attached sockets survive.
    pub async fn ensure_sessions(
        &self,
        params: EnsureLspSession,
    ) -> LspApiResult<Vec<LspSessionInfo>> {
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
        let resolved = resolve_servers(&language_id, &file_path, &params.project_root, &settings);
        if resolved.is_empty() {
            return Err(LspApiError::NotConfigured(format!(
                "no language server configured for language '{language_id}'"
            )));
        }
        let effective = effective_servers(&settings);
        let mut sessions = Vec::with_capacity(resolved.len());
        for (config, root) in resolved {
            // Forward pairing: a server declaring a companion gets
            // its target ensured (with plugin options) before its
            // own session starts serving documents. A pairing
            // failure degrades to an unpaired session with a
            // reason code instead of blocking the source server.
            let mut companion_reason: Option<String> = None;
            if let Some(companion_decl) = &config.companion {
                if let Err(reason) = self
                    .ensure_companion_target(&params, &effective, &config, companion_decl, &root)
                    .await
                {
                    tracing::warn!(
                        server = %config.id,
                        reason = %reason,
                        "companion pairing unavailable; delegating server runs unpaired"
                    );
                    companion_reason = Some(reason);
                }
            }
            // Reverse pairing: when this entry is some other
            // server's companion target and the project meets the
            // dependency trigger, its own documents carry the
            // plugin options too (one target process for both).
            let (desired, plugin_options) = self.reverse_plugin_options(&effective, &config, &root);
            let gate_config = config.clone();
            let mut info = self
                .ensure_one(
                    &params,
                    &language_id,
                    desired,
                    root,
                    gate_config,
                    plugin_options,
                )
                .await?;
            if let Some(reason) = companion_reason {
                if let Ok(session) = self.session(&info.id) {
                    session.set_companion_reason(Some(reason));
                    info = session.info();
                }
            }
            sessions.push(info);
        }
        Ok(sessions)
    }

    /// Ensure the companion target session for `source` at the same
    /// root, with plugin initialization options applied. Failures
    /// map to stable reason codes for session status.
    async fn ensure_companion_target(
        &self,
        params: &EnsureLspSession,
        effective: &[ServerConfig],
        source: &ServerConfig,
        companion_decl: &wf_lsp::servers::CompanionConfig,
        root: &Path,
    ) -> Result<(), String> {
        let target_entry = effective
            .iter()
            .find(|entry| entry.id == companion_decl.server)
            .ok_or_else(|| "missing".to_string())?;
        let plugin = companion::resolve_plugin_options(source, companion_decl, target_entry, root)
            .map_err(str::to_string)?;
        let mut desired = target_entry.clone();
        desired.initialization_options = Some(companion::merge_plugin_options(
            target_entry.initialization_options.clone(),
            plugin.clone(),
        ));
        let target_language = target_entry
            .language_ids
            .first()
            .cloned()
            .unwrap_or_default();
        self.ensure_one(
            params,
            &target_language,
            desired,
            root.to_path_buf(),
            target_entry.clone(),
            Some(plugin),
        )
        .await
        .map_err(|err| match err {
            LspApiError::ApprovalRequired(_) | LspApiError::TrustDisabled(_) => {
                "approval_required".to_string()
            }
            _ => "target_unavailable".to_string(),
        })?;
        Ok(())
    }

    /// When `config` is the declared companion target of another
    /// entry and the project meets that entry's dependency
    /// trigger, fold the plugin options into its desired entry.
    /// Returns the desired entry and the plugin options to record
    /// on the session (both `None`/plain when no pairing applies).
    fn reverse_plugin_options(
        &self,
        effective: &[ServerConfig],
        config: &ServerConfig,
        root: &Path,
    ) -> (ServerConfig, Option<Value>) {
        for entry in effective {
            let Some(companion_decl) = &entry.companion else {
                continue;
            };
            if companion_decl.server != config.id {
                continue;
            }
            if let Some(dependency) = &companion_decl.dependency {
                if !companion::depends_on(root, dependency) {
                    continue;
                }
            }
            match companion::resolve_plugin_options(entry, companion_decl, config, root) {
                Ok(plugin) => {
                    let mut desired = config.clone();
                    desired.initialization_options = Some(companion::merge_plugin_options(
                        config.initialization_options.clone(),
                        plugin.clone(),
                    ));
                    return (desired, Some(plugin));
                }
                Err(reason) => {
                    tracing::debug!(
                        server = %entry.id,
                        reason = %reason,
                        "reverse companion pairing skipped"
                    );
                }
            }
        }
        (config.clone(), None)
    }

    async fn ensure_one(
        &self,
        params: &EnsureLspSession,
        language_id: &str,
        config: ServerConfig,
        root: PathBuf,
        gate_config: ServerConfig,
        plugin_options: Option<Value>,
    ) -> LspApiResult<LspSessionInfo> {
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
        if self.trust_store().is_disabled(&params.project_id) {
            return Err(LspApiError::TrustDisabled(format!(
                "server '{}' in project '{}'",
                gate_config.id, params.project_id
            )));
        }
        if let Some(existing_id) = self.by_key.get(&key).map(|e| e.value().clone()) {
            if let Ok(session) = self.session(&existing_id) {
                session.set_desired_init_options(plugin_options.clone());
                let (reloaded, change) = self.reload_config_for(&session);
                if change == ConfigChange::Relaunch {
                    self.trust_gate(&params.project_id, &gate_config)?;
                }
                self.apply_config(&session, &reloaded);
                let info = session.info();
                if info.status != LspSessionStatus::Exited {
                    match change {
                        ConfigChange::Relaunch => {
                            self.restart_process(&session).await?;
                        }
                        ConfigChange::SettingsOnly => {
                            if session.initialized.load(Ordering::SeqCst) {
                                self.send_configuration(&session).await;
                            }
                        }
                        ConfigChange::Unchanged => {}
                    }
                    return Ok(session.info());
                }
                // Dead process: respawn under the same session id so
                // attached clients keep their websocket.
                self.spawn_into(&session).await?;
                return Ok(session.info());
            }
            self.by_key.remove(&key);
        }

        self.trust_gate(&params.project_id, &gate_config)?;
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
            language_id: language_id.to_string(),
            root: root.clone(),
            doc_base: params.directory.clone(),
            project_root: params.project_root.clone(),
            config: std::sync::RwLock::new(config.clone()),
            desired_init_options: std::sync::RwLock::new(plugin_options.clone()),
            companion_plugin: AtomicBool::new(plugin_options.is_some()),
            companion_reason: std::sync::RwLock::new(None),
            peers: Arc::clone(&self.by_key),
            peer_sessions: Arc::clone(&self.sessions),
            connection: TokioMutex::new(None),
            initialized: AtomicBool::new(false),
            init_params: TokioMutex::new(None),
            init_result: TokioMutex::new(None),
            documents: DocumentRegistry::new(),
            diagnostics: DiagnosticsStore::with_limit(config.max_diagnostics_per_uri),
            client_notifications,
            clients: DashMap::new(),
            last_client: TokioMutex::new(None),
            doc_owners: DashMap::new(),
            recent_saves: DashMap::new(),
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

    /// Reload the session's server entry from project settings and
    /// classify the drift against the live entry.
    fn reload_config_for(&self, session: &LspSession) -> (ServerConfig, ConfigChange) {
        let old = session.config();
        let mut new = self.settings_entry_for(session);
        // Companion plugin options are system-imposed on top of
        // the settings entry; re-apply them so drift is classified
        // against the entry the process actually runs.
        if let Some(options) = session.desired_init_options() {
            new.initialization_options = Some(options);
        }
        let change = classify_config_change(&old, &new);
        (new, change)
    }

    /// The settings-derived entry for a live session (no companion
    /// plugin options applied) — the trust-gate baseline.
    fn settings_entry_for(&self, session: &LspSession) -> ServerConfig {
        let old = session.config();
        let settings = self.settings_for(&session.project_root);
        effective_servers(&settings)
            .into_iter()
            .find(|candidate| candidate.id == old.id)
            .unwrap_or(old)
    }

    fn apply_config(&self, session: &LspSession, config: &ServerConfig) {
        session.set_config(config.clone());
        session
            .diagnostics
            .set_limit(config.max_diagnostics_per_uri);
    }

    /// Push the session entry's settings to the live process.
    async fn send_configuration(&self, session: &Arc<LspSession>) {
        let settings = session.config().settings.unwrap_or_else(|| json!({}));
        let params = uri::rewrite_to_server(
            &json!({"settings": settings}),
            &session.doc_base,
            &session.root,
        );
        if let Ok(connection) = session.connection().await {
            if let Err(err) = connection
                .notify("workspace/didChangeConfiguration", &params)
                .await
            {
                tracing::debug!(error = %err, server = %session.server_id, "LSP settings notification failed");
            }
        }
    }

    /// Restart the process behind one session: shutdown, respawn,
    /// re-initialize from the cached client parameters (which also
    /// replays tracked documents and the entry settings).
    async fn restart_process(&self, session: &Arc<LspSession>) -> LspApiResult<()> {
        if let Some(old) = session.connection.lock().await.take() {
            old.shutdown(DEFAULT_REQUEST_TIMEOUT).await;
        }
        session.initialized.store(false, Ordering::SeqCst);
        *session.init_result.lock().await = None;
        self.spawn_into(session).await?;
        if let Some(params) = session.init_params.lock().await.clone() {
            self.initialize(&session.id, params).await?;
        }
        Ok(())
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
        let config = session.config();
        session
            .companion_plugin
            .store(session.desired_init_options().is_some(), Ordering::SeqCst);
        let sandbox_hook =
            sandbox_hook_for(&config).map_err(|message| LspApiError::Unavailable(message))?;
        // A fresh process has no negotiated state and no dynamic
        // watch registrations; the next initialize replays both.
        *session.init_result.lock().await = None;
        match session.watch_patterns.write() {
            Ok(mut guard) => guard.clear(),
            Err(poisoned) => poisoned.into_inner().clear(),
        }
        let connection = LspConnection::start(
            &config.command,
            &config.args,
            &config.env,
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
                        pump_session
                            .handle_server_notification(&message, &root)
                            .await;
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
        let config = session.config();
        let mut params = uri::rewrite_to_server(&client_params, &session.doc_base, &session.root);
        if params.get("initializationOptions").is_none() {
            if let Some(options) = &config.initialization_options {
                params["initializationOptions"] = options.clone();
            }
        }
        uri::apply_position_encodings(&mut params, &config.offered_position_encodings());
        let timeout = Duration::from_secs(config.connect_timeout_secs.max(1));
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
        if let Some(settings) = &config.settings {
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
        self.notify_from_client(session_id, None, method, params)
            .await
    }

    /// Forward one socket-originated notification (or a server-side
    /// replay when `client_id` is None), recording which attached
    /// client owns each touched document so later server-to-client
    /// requests can be routed to the socket that opened it.
    pub async fn notify_from_client(
        &self,
        session_id: &str,
        client_id: Option<&str>,
        method: &str,
        params: &Value,
    ) -> LspApiResult<()> {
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
        if method == "textDocument/didSave" {
            if let Some(uri) = &pre_change_uri {
                session.recent_saves.insert(uri.clone(), now());
            }
        }
        if let (Some(client), Some(uri)) = (client_id, pre_change_uri.as_deref()) {
            match method {
                "textDocument/didOpen" | "textDocument/didChange" => {
                    session
                        .doc_owners
                        .insert(uri.to_string(), client.to_string());
                }
                "textDocument/didClose" => {
                    let owned = session
                        .doc_owners
                        .get(uri)
                        .is_some_and(|owner| owner.value() == client);
                    if owned {
                        session.doc_owners.remove(uri);
                    }
                }
                _ => {}
            }
        }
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
                        // The editor stays authoritative. When the
                        // batch carries a full-text entry, adopt it as
                        // the mirrored text so one drift heals at the
                        // next full sync instead of compounding.
                        match full_text_of(changes) {
                            Some(full) => {
                                let language_id = session
                                    .documents
                                    .get(&uri)
                                    .map(|state| state.language_id)
                                    .unwrap_or_default();
                                session.documents.open(&uri, &language_id, version, full);
                                tracing::warn!(error = %err, uri = %uri, "LSP document tracking diverged; full text adopted");
                            }
                            None => {
                                tracing::warn!(error = %err, uri = %uri, "LSP document tracking diverged");
                            }
                        }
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
    /// plus every live pooled session. With a project scope, probes
    /// also carry install-plan sources and trust views.
    pub fn status_view(
        &self,
        project_root: Option<&Path>,
        project_id: Option<&str>,
    ) -> LspStatusView {
        let dir = self.settings_dir_path();
        let settings = match project_root {
            Some(root) => self.settings_for(root),
            None => load_and_merge(dir.as_deref(), None),
        };
        let mut servers = probe_servers_at(&settings, project_root);
        // Annotate install-plan sources and trust views per probe.
        let project_install_ids: std::collections::HashSet<String> = match project_root {
            Some(root) => load_and_merge(None, Some(root))
                .servers
                .iter()
                .filter(|entry| !entry.install.is_empty())
                .map(|entry| entry.id.clone())
                .collect(),
            None => Default::default(),
        };
        let global_install_ids: std::collections::HashSet<String> =
            load_and_merge(dir.as_deref(), None)
                .servers
                .iter()
                .filter(|entry| !entry.install.is_empty())
                .map(|entry| entry.id.clone())
                .collect();
        let effective = effective_servers(&settings);
        for probe in &mut servers {
            if let Some(plan) = &mut probe.install {
                if project_install_ids.contains(probe.server_id.as_str()) {
                    plan.source = "project".to_string();
                } else if global_install_ids.contains(probe.server_id.as_str()) {
                    plan.source = "global".to_string();
                }
            }
            if let (Some(_root), Some(pid)) = (project_root, project_id) {
                if let Some(config) = effective.iter().find(|e| e.id == probe.server_id) {
                    probe.trust = Some(self.trust_probe_for(pid, config));
                }
            }
        }
        LspStatusView {
            servers,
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

    /// Attach one IDE websocket sink. Several sockets may attach to
    /// the same pooled session (multiple tabs); document ownership
    /// recorded through `notify_from_client` routes server requests,
    /// and the most recent attach remains the fallback sink.
    pub async fn attach_client(
        &self,
        session_id: &str,
        client_id: &str,
        sink: mpsc::Sender<Value>,
    ) {
        if let Ok(session) = self.session(session_id) {
            session.touch();
            session.clients.insert(client_id.to_string(), sink);
            *session.last_client.lock().await = Some(client_id.to_string());
        }
    }

    pub async fn detach_client(&self, session_id: &str, client_id: &str) {
        if let Ok(session) = self.session(session_id) {
            session.clients.remove(client_id);
            session.doc_owners.retain(|_, owner| owner != client_id);
            let mut guard = session.last_client.lock().await;
            if guard.as_deref() == Some(client_id) {
                *guard = session
                    .clients
                    .iter()
                    .next()
                    .map(|entry| entry.key().clone());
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

    /// Restart the session process with a freshly reloaded entry:
    /// shutdown, respawn, re-initialize from the cached client
    /// parameters and replay open documents.
    pub async fn restart(&self, session_id: &str) -> LspApiResult<LspSessionInfo> {
        let session = self.session(session_id)?;
        let (reloaded, change) = self.reload_config_for(&session);
        if change == ConfigChange::Relaunch {
            let gate_config = self.settings_entry_for(&session);
            self.trust_gate(&session.project_id, &gate_config)?;
        }
        self.apply_config(&session, &reloaded);
        self.restart_process(&session).await?;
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
                .config()
                .idle_timeout_secs
                .map(Duration::from_secs)
                .unwrap_or(idle_timeout);
            let horizon = now_ms - effective.as_millis() as i64;
            let idle = session.last_activity.load(Ordering::Relaxed) < horizon;
            // Any attached socket keeps the session alive; attaches
            // also stamp activity, so an adoption racing this sweep
            // reads as recent activity rather than idle.
            let attached = !session.clients.is_empty();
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

/// First range-free change text in a batch, if any. Used to heal
/// the document mirror after a diverged incremental change.
fn full_text_of(changes: &[Value]) -> Option<&str> {
    changes
        .iter()
        .find(|change| change.get("range").is_none())
        .and_then(|change| change.get("text"))
        .and_then(Value::as_str)
}

/// Collect browser-facing document URIs referenced by a value:
/// URI-valued fields and URI-shaped mapping keys (workspace edits).
fn collect_document_uris(value: &Value, out: &mut Vec<String>) {
    const URI_KEYS: &[&str] = &["uri", "targetUri", "oldUri", "newUri", "baseUri"];
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if key.starts_with(uri::WF_URI_PREFIX) {
                    out.push(key.clone());
                }
                if URI_KEYS.contains(&key.as_str()) {
                    if let Some(text) = child.as_str() {
                        if text.starts_with(uri::WF_URI_PREFIX) && !out.iter().any(|u| u == text) {
                            out.push(text.to_string());
                        }
                    }
                }
                collect_document_uris(child, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_document_uris(item, out);
            }
        }
        _ => {}
    }
}

impl LspSession {
    /// Sink for one server-to-client request: the owner of the
    /// first referenced document still attached, else the most
    /// recently attached client.
    async fn pick_client_sink(&self, uris: &[String]) -> Option<mpsc::Sender<Value>> {
        for uri in uris {
            if let Some(owner) = self.doc_owners.get(uri) {
                if let Some(sink) = self.clients.get(owner.value()) {
                    return Some(sink.value().clone());
                }
            }
        }
        let last = self.last_client.lock().await.clone();
        last.and_then(|id| self.clients.get(&id).map(|entry| entry.value().clone()))
    }

    /// One notification from the server: fold diagnostics into the
    /// snapshot, rewrite URIs, and broadcast to attached clients.
    /// On utf-8 sessions positions are converted back to the editor's
    /// UTF-16 columns before storing or broadcasting, so snapshots
    /// and pushes share one encoding.
    async fn handle_server_notification(&self, message: &Value, doc_base: &Path) {
        // Companion delegation never reaches browsers: a server
        // that declared a companion expects the bridge inside this
        // process to execute its tsserver commands on the paired
        // target and answer with `tsserver/response`. Unparseable
        // delegations get an empty answer so the source server
        // cannot block forever on one.
        if message.get("method").and_then(Value::as_str) == Some("tsserver/request")
            && self.config().companion.is_some()
        {
            match message.get("params") {
                Some(params) => self.bridge_tsserver(params).await,
                None => {
                    tracing::warn!(server = %self.server_id, "tsserver/request without params dropped")
                }
            }
            return;
        }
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

    /// Execute one delegated tsserver command on the companion
    /// target (same project and root, plugin-loaded) and answer
    /// the source server. Every failure path answers with a null
    /// body: the source waits for the reply before continuing, so
    /// a missing or busy target must fail fast, never hang.
    async fn bridge_tsserver(&self, params: &Value) {
        let Some(request) = companion::parse_tsserver_request(params) else {
            tracing::warn!(server = %self.server_id, "unparseable tsserver/request dropped");
            return;
        };
        let body = self.bridged_body(&request.command, &request.args).await;
        let reply = companion::tsserver_response_params(&request.seq, &body, request.nested);
        match self.connection().await {
            Ok(connection) => {
                if let Err(err) = connection.notify("tsserver/response", &reply).await {
                    tracing::debug!(error = %err, server = %self.server_id, "tsserver/response failed");
                }
            }
            Err(err) => {
                tracing::debug!(error = %err, server = %self.server_id, "no live connection to answer tsserver/request");
            }
        }
    }

    /// Run `command` on the paired target and extract the response
    /// body; `null` whenever the target cannot run it.
    async fn bridged_body(&self, command: &str, args: &Value) -> Value {
        let Some(companion_decl) = self.config().companion else {
            return Value::Null;
        };
        let target_id = self
            .peers
            .iter()
            .find(|entry| {
                let key = entry.key();
                key.project_id == self.project_id
                    && key.root == self.root
                    && key.server_id == companion_decl.server
            })
            .map(|entry| entry.value().clone());
        let Some(target_id) = target_id else {
            return Value::Null;
        };
        let Some(target) = self
            .peer_sessions
            .get(&target_id)
            .map(|entry| entry.value().clone())
        else {
            return Value::Null;
        };
        if !target.companion_plugin.load(Ordering::SeqCst) {
            return Value::Null;
        }
        // The target may still be handshaking when the first
        // delegation arrives; wait (bounded) for initialization
        // instead of failing work the target is about to serve.
        let deadline = tokio::time::Instant::now() + SERVER_REQUEST_TIMEOUT;
        while !target.initialized.load(Ordering::SeqCst) {
            if tokio::time::Instant::now() >= deadline {
                return Value::Null;
            }
            match target.connection.try_lock() {
                Ok(guard) if guard.is_none() => return Value::Null,
                Ok(guard) => {
                    if guard.as_ref().is_some_and(|conn| conn.is_exited()) {
                        return Value::Null;
                    }
                }
                Err(_) => {}
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let Ok(connection) = target.connection().await else {
            return Value::Null;
        };
        let caps = connection.server_capabilities();
        if caps.has("executeCommandProvider") && !caps.allows_command("typescript.tsserverRequest")
        {
            return Value::Null;
        }
        let params = json!({
            "command": "typescript.tsserverRequest",
            "arguments": [command, args, {"isAsync": true, "lowPriority": true}],
        });
        match connection
            .request("workspace/executeCommand", &params, SERVER_REQUEST_TIMEOUT)
            .await
        {
            Ok(result) => result.get("body").cloned().unwrap_or(result),
            Err(err) => {
                tracing::debug!(error = %err, command = %command, "bridged tsserver command failed");
                Value::Null
            }
        }
    }

    /// Answer a `workspace/configuration` request from the entry's
    /// settings: one result per item, the section (dotted) walked
    /// into the settings object, null where the section is absent.
    fn configuration_answer(&self, params: &Value) -> Value {
        let settings = self.config().settings.clone().unwrap_or(Value::Null);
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
        // Route to the socket that opened the referenced document
        // when several tabs share this session; fall back to the
        // most recent attach for ownerless requests.
        let mut uris = Vec::new();
        collect_document_uris(&rewritten, &mut uris);
        let sink = self.pick_client_sink(&uris).await;
        let Some(sink) = sink else {
            self.pending_client.remove(&request_id.key());
            return Err(LspError::CapabilityUnavailable(
                "no IDE client attached to answer server requests".to_string(),
            ));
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
        .expect("known profile ok")
        .is_some());
    }

    #[test]
    fn config_change_classification_splits_settings_from_launch() {
        let base = config_with_profile(None);
        assert_eq!(
            classify_config_change(&base, &base.clone()),
            ConfigChange::Unchanged
        );
        let mut settings_only = base.clone();
        settings_only.settings = Some(json!({"rust-analyzer": {}}));
        assert_eq!(
            classify_config_change(&base, &settings_only),
            ConfigChange::SettingsOnly
        );
        let mut capped = base.clone();
        capped.max_diagnostics_per_uri = 10;
        assert_eq!(
            classify_config_change(&base, &capped),
            ConfigChange::SettingsOnly
        );
        let mut relaunched = base.clone();
        relaunched.command = "other-ls".to_string();
        assert_eq!(
            classify_config_change(&base, &relaunched),
            ConfigChange::Relaunch
        );
        let mut options = base.clone();
        options.initialization_options = Some(json!({"x": 1}));
        assert_eq!(
            classify_config_change(&base, &options),
            ConfigChange::Relaunch
        );
    }

    #[test]
    fn document_uri_collection_covers_fields_and_edit_keys() {
        let value = json!({
            "edit": {
                "changes": {"wf://work/a.rs": [{"newText": "x"}]},
                "documentChanges": [{"targetUri": "wf://work/b.rs"}]
            },
            "textDocument": {"uri": "wf://work/a.rs"},
            "other": "wf://work/not-a-uri-field.rs"
        });
        let mut uris = Vec::new();
        collect_document_uris(&value, &mut uris);
        assert_eq!(uris, vec!["wf://work/a.rs", "wf://work/b.rs"]);
    }

    #[tokio::test]
    async fn trust_gate_blocks_project_command_until_approved() {
        let project = tempfile::tempdir().expect("project dir");
        let settings_dir = tempfile::tempdir().expect("settings dir");
        std::fs::create_dir_all(project.path().join(".wf")).expect("wf dir");
        let write_entry = |body: &str| {
            std::fs::write(project.path().join(".wf/lsp.json"), body).expect("write entry")
        };
        write_entry(r#"{"servers":[{"id":"rust","command":"probe-ls","args":["--x"]}]}"#);
        let manager = LspManager::new();
        manager.set_settings_dir(Some(settings_dir.path().to_path_buf()));
        let entry = |manager: &LspManager| {
            effective_servers(&manager.settings_for(project.path()))
                .into_iter()
                .find(|candidate| candidate.id == "rust")
                .expect("rust entry")
        };
        let config = entry(&manager);
        assert!(matches!(
            manager.trust_gate("proj", &config),
            Err(LspApiError::ApprovalRequired(_))
        ));
        assert_eq!(
            manager.trust_probe_for("proj", &config).state,
            "approval_required"
        );
        manager
            .trust_action("proj", project.path(), "rust", TrustAction::Approve)
            .await
            .expect("approve");
        assert!(manager.trust_gate("proj", &config).is_ok());
        assert_eq!(manager.trust_probe_for("proj", &config).state, "approved");
        // Settings-only drift does not re-ask.
        write_entry(
            r#"{"servers":[{"id":"rust","command":"probe-ls","args":["--x"],"settings":{"rust-analyzer":{"check":{}}}}]}"#,
        );
        let config = entry(&manager);
        assert!(manager.trust_gate("proj", &config).is_ok());
        // Launch drift re-asks.
        write_entry(r#"{"servers":[{"id":"rust","command":"probe-ls","args":["--y"]}]}"#);
        let config = entry(&manager);
        assert!(matches!(
            manager.trust_gate("proj", &config),
            Err(LspApiError::ApprovalRequired(_))
        ));
        // Disable wins over everything until explicitly enabled.
        manager
            .trust_action("proj", project.path(), "rust", TrustAction::Disable)
            .await
            .expect("disable");
        assert!(matches!(
            manager.trust_gate("proj", &config),
            Err(LspApiError::TrustDisabled(_))
        ));
    }

    #[test]
    fn full_text_extraction_skips_ranged_changes() {
        let changes = vec![
            json!({"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "text": "x"}),
            json!({"text": "whole file"}),
        ];
        assert_eq!(full_text_of(&changes), Some("whole file"));
        let ranged_only = vec![json!({"range": {}, "text": "x"})];
        assert_eq!(full_text_of(&ranged_only), None);
    }
}
