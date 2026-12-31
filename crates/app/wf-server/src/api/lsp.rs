//! LSP transport: pooled session REST surface plus a bidirectional
//! WebSocket JSON-RPC bridge.
//!
//! The websocket is a passthrough with translation at the edges: the
//! manager owns the initialize handshake, URI rewriting and
//! server-to-client request routing, while request/notification
//! payloads themselves are forwarded generically so new language
//! features do not need a new REST action each. Diagnostics additionally
//! ride a REST snapshot read for the Problems panel's first paint and
//! for resync after a dropped notification push.

use std::time::Duration;

use axum::body::Body;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, Path, Query, State};
use axum::http::{header, HeaderMap, Request};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::Router;
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use utoipa::{IntoParams, ToSchema};

use crate::directory::DirectoryScope;
use crate::envelope::{error_response, ok};
use crate::extract::IdPath;
use crate::router::ApiState;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/lsp/sessions", post(handle_create_lsp_session))
        .route("/lsp/sessions/resolve", post(handle_resolve_lsp_sessions))
        .route("/lsp/sessions", get(handle_list_lsp_sessions))
        .route("/lsp/status", get(handle_lsp_status))
        .route("/lsp/sessions/{id}", get(handle_get_lsp_session))
        .route(
            "/lsp/sessions/{id}/diagnostics",
            get(handle_lsp_diagnostics),
        )
        .route(
            "/lsp/sessions/{id}/restart",
            post(handle_restart_lsp_session),
        )
        .route("/lsp/trust", post(handle_lsp_trust))
        .route("/lsp/sessions/{id}/connect", get(handle_connect_lsp))
        .route(
            "/lsp/sessions/{id}/connect-token",
            post(handle_lsp_connect_token),
        )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LspSessionStatus {
    Starting,
    Ready,
    Exited,
}

impl From<wf_api::lsp::LspSessionStatus> for LspSessionStatus {
    fn from(value: wf_api::lsp::LspSessionStatus) -> Self {
        match value {
            wf_api::lsp::LspSessionStatus::Starting => Self::Starting,
            wf_api::lsp::LspSessionStatus::Ready => Self::Ready,
            wf_api::lsp::LspSessionStatus::Exited => Self::Exited,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct LspSession {
    pub id: String,
    pub server_id: String,
    pub language_id: String,
    pub root: String,
    pub status: LspSessionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Bounded stderr tail of the server process; populated only
    /// on single-session reads, where it diagnoses start failures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr_tail: Option<String>,
    /// Companion pairing failure reason code, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_reason: Option<String>,
}

impl From<wf_api::lsp::LspSessionInfo> for LspSession {
    fn from(view: wf_api::lsp::LspSessionInfo) -> Self {
        Self {
            id: view.id,
            server_id: view.server_id,
            language_id: view.language_id,
            root: view.root,
            status: LspSessionStatus::from(view.status),
            pid: view.pid,
            stderr_tail: None,
            companion_reason: view.companion_reason.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct LspInstallPlan {
    pub via: String,
    pub command: String,
    /// `available`, `missingTool` or `needsFile`.
    pub status: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_package: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct LspTrustProbe {
    pub state: String,
    pub digest: String,
    pub project_originated: bool,
    pub args: Vec<String>,
    pub env: std::collections::HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct LspServerProbe {
    pub server_id: String,
    pub command: String,
    pub language_ids: Vec<String>,
    pub found: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<String>,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<LspInstallPlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust: Option<LspTrustProbe>,
}

impl From<wf_lsp::servers::ServerProbe> for LspServerProbe {
    fn from(probe: wf_lsp::servers::ServerProbe) -> Self {
        Self {
            server_id: probe.server_id,
            command: probe.command,
            language_ids: probe.language_ids,
            found: probe.found,
            resolved: probe.resolved,
            enabled: probe.enabled,
            install: probe.install.map(|plan| LspInstallPlan {
                via: plan.via,
                command: plan.command,
                status: match plan.status {
                    wf_lsp::servers::InstallStatus::Available => "available".to_string(),
                    wf_lsp::servers::InstallStatus::MissingTool => "missingTool".to_string(),
                    wf_lsp::servers::InstallStatus::NeedsFile => "needsFile".to_string(),
                },
                source: plan.source,
                needs_package: plan.needs_package,
            }),
            trust: probe.trust.map(|trust| LspTrustProbe {
                state: trust.state,
                digest: trust.digest,
                project_originated: trust.project_originated,
                args: trust.args,
                env: trust.env,
            }),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct LspStatus {
    pub servers: Vec<LspServerProbe>,
    pub sessions: Vec<LspSession>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct CreateLspSessionBody {
    /// Editor language id; derived from `path` when omitted.
    #[serde(default)]
    language_id: Option<String>,
    /// Workspace-relative file path used for root resolution.
    #[serde(default)]
    path: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ConnectQuery {
    /// Single-use connect ticket; when present the handshake
    /// authenticates with it instead of the API key.
    ticket: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct LspDiagnosticEntry {
    pub severity: u32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub line: u32,
    pub character: u32,
    pub end_line: u32,
    pub end_character: u32,
}

impl From<wf_lsp::diagnostics::DiagnosticEntry> for LspDiagnosticEntry {
    fn from(entry: wf_lsp::diagnostics::DiagnosticEntry) -> Self {
        Self {
            severity: entry.severity,
            message: entry.message,
            source: entry.source,
            code: entry.code,
            line: entry.line,
            character: entry.character,
            end_line: entry.end_line,
            end_character: entry.end_character,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct LspDiagnosticsFile {
    /// Browser-facing `wf://` document URI.
    pub uri: String,
    pub diagnostics: Vec<LspDiagnosticEntry>,
}

fn manager() -> &'static wf_api::lsp::LspManager {
    wf_api::lsp::global_manager()
}

/// Directory-scope gate for session-addressed reads: the session
/// must belong to the project the request directory anchors at.
/// A missing scope is rejected like it is on creation, so session
/// ids alone never authorize cross-project reads.
fn session_in_scope(scope: Option<&DirectoryScope>, session_id: &str) -> Result<(), String> {
    let scope = scope.ok_or_else(|| "request directory is required".to_string())?;
    match manager().session_project(session_id) {
        Ok(project_id) if project_id == scope.project_id => Ok(()),
        Ok(_) => Err("LSP session belongs to another project".to_string()),
        Err(err) => Err(err.to_string()),
    }
}

#[utoipa::path(post, path = "/api/v1/lsp/sessions", operation_id = "post_lsp_sessions", tag = "lsp", request_body = CreateLspSessionBody, responses((status = 200, description = "LSP session ensured", body = crate::envelope::ApiEnvelope<LspSession>)), security(("api_key" = [])))]
pub(crate) async fn handle_create_lsp_session(
    State(_state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    body: Option<axum::Json<CreateLspSessionBody>>,
) -> impl IntoResponse {
    let body = body.map(|b| b.0).unwrap_or(CreateLspSessionBody {
        language_id: None,
        path: None,
    });
    // Spawning a language server without a directory is rejected: the
    // session would otherwise run against a workspace the client never
    // named. Untrusted workspaces never auto-start a server because
    // language servers execute project code.
    let scope = match scope.as_ref() {
        Some(scope) => scope,
        None => {
            return error_response(wf_api::ApiError::Validation(
                "request directory is required".to_string(),
            ));
        }
    };
    let params = wf_api::lsp::EnsureLspSession {
        project_id: scope.project_id.clone(),
        directory: scope.directory.clone(),
        project_root: scope.project.clone(),
        trusted: scope.trusted,
        language_id: body.language_id,
        path: body.path,
    };
    match manager().ensure_session(params).await {
        Ok(view) => ok(LspSession::from(view)).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(post, path = "/api/v1/lsp/sessions/resolve", operation_id = "post_lsp_sessions_resolve", tag = "lsp", request_body = CreateLspSessionBody, responses((status = 200, description = "All pooled sessions for the file, preferred first", body = crate::envelope::ApiEnvelope<Vec<LspSession>>)), security(("api_key" = [])))]
pub(crate) async fn handle_resolve_lsp_sessions(
    State(_state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    body: Option<axum::Json<CreateLspSessionBody>>,
) -> impl IntoResponse {
    let body = body.map(|b| b.0).unwrap_or(CreateLspSessionBody {
        language_id: None,
        path: None,
    });
    let scope = match scope.as_ref() {
        Some(scope) => scope,
        None => {
            return error_response(wf_api::ApiError::Validation(
                "request directory is required".to_string(),
            ));
        }
    };
    let params = wf_api::lsp::EnsureLspSession {
        project_id: scope.project_id.clone(),
        directory: scope.directory.clone(),
        project_root: scope.project.clone(),
        trusted: scope.trusted,
        language_id: body.language_id,
        path: body.path,
    };
    match manager().ensure_sessions(params).await {
        Ok(views) => {
            let sessions: Vec<LspSession> = views.into_iter().map(Into::into).collect();
            ok(sessions).into_response()
        }
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/lsp/sessions", operation_id = "get_lsp_sessions", tag = "lsp", responses((status = 200, description = "All LSP sessions", body = crate::envelope::ApiEnvelope<Vec<LspSession>>)), security(("api_key" = [])))]
pub(crate) async fn handle_list_lsp_sessions(
    State(_state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    let project_id = scope.as_ref().map(|scope| scope.project_id.clone());
    let sessions: Vec<LspSession> = manager()
        .list()
        .into_iter()
        .filter(|view| match &project_id {
            Some(project_id) => view.project_id == *project_id,
            None => false,
        })
        .map(Into::into)
        .collect();
    ok(sessions).into_response()
}

/// Health view for remote deployments: which configured language
/// servers have binaries on this host right now, plus live sessions.
/// A missing binary here explains a later NotConfigured on ensure.
#[utoipa::path(get, path = "/api/v1/lsp/status", operation_id = "get_lsp_status", tag = "lsp", responses((status = 200, description = "LSP server probes and sessions", body = crate::envelope::ApiEnvelope<LspStatus>)), security(("api_key" = [])))]
pub(crate) async fn handle_lsp_status(
    State(_state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
) -> impl IntoResponse {
    let project_root = scope.as_ref().map(|s| s.project.clone());
    let view = manager().status_view(
        project_root.as_deref(),
        scope.as_ref().map(|s| s.project_id.as_str()),
    );
    let sessions: Vec<LspSession> = view
        .sessions
        .into_iter()
        .filter(|session| match scope.as_ref() {
            Some(scope) => session.project_id == scope.project_id,
            None => false,
        })
        .map(Into::into)
        .collect();
    ok(LspStatus {
        servers: view.servers.into_iter().map(Into::into).collect(),
        sessions,
    })
    .into_response()
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct LspTrustBody {
    pub server_id: String,
    /// `approve`, `ignore`, `disable` or `enable`.
    pub action: String,
}

/// Record a user trust decision for one server in the scoped
/// project. The digest and resolved program are recomputed
/// server-side from the current effective entry; clients never
/// supply them.
#[utoipa::path(post, path = "/api/v1/lsp/trust", operation_id = "post_lsp_trust", tag = "lsp", request_body = LspTrustBody, responses((status = 200, description = "Trust decision recorded", body = crate::envelope::ApiEnvelope<serde_json::Value>)), security(("api_key" = [])))]
pub(crate) async fn handle_lsp_trust(
    State(_state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    body: Option<axum::Json<LspTrustBody>>,
) -> impl IntoResponse {
    let scope = match scope.as_ref() {
        Some(scope) => scope,
        None => {
            return error_response(wf_api::ApiError::Validation(
                "request directory is required".to_string(),
            ));
        }
    };
    let Some(axum::Json(body)) = body else {
        return error_response(wf_api::ApiError::Validation(
            "missing trust action body".to_string(),
        ));
    };
    let action = match body.action.as_str() {
        "approve" => wf_api::lsp::TrustAction::Approve,
        "ignore" => wf_api::lsp::TrustAction::Ignore,
        "disable" => wf_api::lsp::TrustAction::Disable,
        "enable" => wf_api::lsp::TrustAction::Enable,
        other => {
            return error_response(wf_api::ApiError::Validation(format!(
                "unknown trust action '{other}'"
            )));
        }
    };
    match manager()
        .trust_action(&scope.project_id, &scope.project, &body.server_id, action)
        .await
    {
        Ok(()) => ok(json!({})).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/lsp/sessions/{id}", operation_id = "get_lsp_session", tag = "lsp", params(IdPath), responses((status = 200, description = "LSP session", body = crate::envelope::ApiEnvelope<LspSession>)), security(("api_key" = [])))]
pub(crate) async fn handle_get_lsp_session(
    State(_state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    if let Err(message) = session_in_scope(scope.as_ref(), &id) {
        return error_response(wf_api::ApiError::Validation(message));
    }
    match manager().status(&id) {
        Ok(view) => {
            let mut session = LspSession::from(view);
            session.stderr_tail = manager().stderr_tail(&id).await.ok();
            ok(session).into_response()
        }
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(get, path = "/api/v1/lsp/sessions/{id}/diagnostics", operation_id = "get_lsp_diagnostics", tag = "lsp", params(IdPath), responses((status = 200, description = "LSP diagnostics snapshot", body = crate::envelope::ApiEnvelope<Vec<LspDiagnosticsFile>>)), security(("api_key" = [])))]
pub(crate) async fn handle_lsp_diagnostics(
    State(_state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    if let Err(message) = session_in_scope(scope.as_ref(), &id) {
        return error_response(wf_api::ApiError::Validation(message));
    }
    match manager().diagnostics(&id) {
        Ok(files) => {
            let files: Vec<LspDiagnosticsFile> = files
                .into_iter()
                .map(|(uri, diagnostics)| LspDiagnosticsFile {
                    uri,
                    diagnostics: diagnostics.into_iter().map(Into::into).collect(),
                })
                .collect();
            ok(files).into_response()
        }
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(post, path = "/api/v1/lsp/sessions/{id}/restart", operation_id = "post_lsp_restart", tag = "lsp", params(IdPath), responses((status = 200, description = "LSP session restarted", body = crate::envelope::ApiEnvelope<LspSession>)), security(("api_key" = [])))]
pub(crate) async fn handle_restart_lsp_session(
    State(_state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    if let Err(message) = session_in_scope(scope.as_ref(), &id) {
        return error_response(wf_api::ApiError::Validation(message));
    }
    match manager().restart(&id).await {
        Ok(view) => ok(LspSession::from(view)).into_response(),
        Err(err) => error_response(err.into()),
    }
}

#[utoipa::path(post, path = "/api/v1/lsp/sessions/{id}/connect-token", operation_id = "post_lsp_connect_token", tag = "lsp", params(IdPath), responses((status = 200, description = "WebSocket connect ticket", body = crate::envelope::ApiEnvelope<crate::api::ticket::StreamTicket>), (status = 403, description = "Origin or marker check failed", body = crate::envelope::ErrorResponse), (status = 404, description = "LSP session not found", body = crate::envelope::ErrorResponse)), security(("api_key" = [])))]
pub(crate) async fn handle_lsp_connect_token(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !crate::api::ticket::ticket_request_authorized(&headers, &state.config.cors) {
        return crate::envelope::ticket_invalid("invalid LSP connect-token request");
    }
    if let Err(message) = session_in_scope(scope.as_ref(), &id) {
        return crate::envelope::ticket_invalid(&message);
    }
    if let Err(err) = manager().status(&id) {
        return error_response(err.into());
    }
    let scope = crate::api::ticket::TicketScope::Lsp { id };
    let ticket = crate::api::ticket::issue(scope);
    ok(crate::api::ticket::StreamTicket {
        ticket,
        expires_in: crate::api::ticket::TICKET_TTL_SECS,
    })
    .into_response()
}

#[utoipa::path(get, path = "/api/v1/lsp/sessions/{id}/connect", operation_id = "get_lsp_connect", tag = "lsp", params(IdPath, ConnectQuery), responses((status = 200, description = "LSP websocket JSON-RPC stream", body = serde_json::Value)), security(("api_key" = [])))]
pub(crate) async fn handle_connect_lsp(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(id): Path<String>,
    Query(query): Query<ConnectQuery>,
    ws: WebSocketUpgrade,
    request: Request<Body>,
) -> axum::response::Response {
    // When the upgrade carries a directory it must name the
    // session's own project; ticket-only upgrades were already
    // scoped when the ticket was issued.
    if let Some(scope) = scope.as_ref() {
        if session_in_scope(Some(scope), &id).is_err() {
            return error_response(wf_api::ApiError::Validation(
                "LSP session belongs to another project".to_string(),
            ));
        }
    }
    if let Err(err) = manager().status(&id) {
        return error_response(err.into());
    }
    ws.on_upgrade(move |socket| handle_lsp_socket(socket, state, id, query.ticket, request))
}

/// A ticket (when present) is the credential: consume it and require an
/// allowed origin. Otherwise fall back to the API key handshake.
fn authorize_lsp_handshake(
    state: &ApiState,
    id: &str,
    ticket: Option<&str>,
    request: &Request<Body>,
) -> Result<(), (u16, String)> {
    if let Some(ticket) = ticket {
        let origin = request
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok());
        let scope = crate::api::ticket::TicketScope::Lsp { id: id.to_string() };
        let origin_ok = origin
            .map(|value| crate::middleware::origin_allowed(Some(value), &state.config.cors))
            .unwrap_or(true);
        if origin_ok && crate::api::ticket::consume(ticket, &scope) {
            return Ok(());
        }
        return Err((4003, "invalid LSP connect ticket".to_string()));
    }
    crate::middleware::authenticate_socket_connection(
        &state.config.auth,
        &state.config.cors,
        request,
    )
    .map_err(|msg| (4001, msg))
}

async fn handle_lsp_socket(
    socket: WebSocket,
    state: ApiState,
    id: String,
    ticket: Option<String>,
    request: Request<Body>,
) {
    match authorize_lsp_handshake(&state, &id, ticket.as_deref(), &request) {
        Ok(()) => {}
        Err((code, reason)) => {
            let mut socket = socket;
            let _ = socket
                .send(Message::Close(Some(CloseFrame {
                    code,
                    reason: reason.into(),
                })))
                .await;
            return;
        }
    }

    let mgr = manager();
    let (mut sender, mut receiver) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<Value>(256);

    // The send task owns the socket half: queued JSON-RPC values in,
    // text frames out, with the same 30s heartbeat cadence as PTY.
    let send_task = tokio::spawn(async move {
        let mut heartbeat = tokio::time::interval(Duration::from_secs(30));
        heartbeat.tick().await;
        loop {
            tokio::select! {
                _ = heartbeat.tick() => {
                    if sender.send(Message::Ping(Vec::new().into())).await.is_err() {
                        break;
                    }
                }
                queued = out_rx.recv() => {
                    match queued {
                        Some(value) => {
                            if sender.send(Message::Text(value.to_string().into())).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
            }
        }
    });

    // Server notifications fan out to every attached client through the
    // session broadcast; a lagged subscriber resyncs from the snapshot.
    let forward_tx = out_tx.clone();
    let forward_id = id.clone();
    let forward_task = tokio::spawn(async move {
        let mut rx = match manager().subscribe(&forward_id) {
            Ok(rx) => rx,
            Err(_) => return,
        };
        loop {
            match rx.recv().await {
                Ok(message) => {
                    if forward_tx.send(message).await.is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    resync_diagnostics(&forward_id, &forward_tx).await;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    // Server-to-client requests are answered by the most recently
    // attached client; the per-socket id stops a closing stale
    // socket from detaching its successor.
    static CLIENT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let client_id = format!(
        "ws-{}",
        CLIENT_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    );
    mgr.attach_client(&id, &client_id, out_tx.clone()).await;

    while let Some(Ok(message)) = receiver.next().await {
        let Message::Text(text) = message else {
            if matches!(message, Message::Close(_)) {
                break;
            }
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        dispatch_client_message(&id, &client_id, value, out_tx.clone()).await;
    }

    mgr.detach_client(&id, &client_id).await;
    forward_task.abort();
    send_task.abort();
}

async fn resync_diagnostics(session_id: &str, out_tx: &mpsc::Sender<Value>) {
    if let Ok(files) = manager().diagnostics(session_id) {
        for (doc_uri, entries) in files {
            let message = json!({
                "jsonrpc": "2.0",
                "method": "textDocument/publishDiagnostics",
                "params": {
                    "uri": doc_uri,
                    "diagnostics": entries
                        .into_iter()
                        .map(|e| {
                            json!({
                                "range": {
                                    "start": {"line": e.line, "character": e.character},
                                    "end": {"line": e.end_line, "character": e.end_character},
                                },
                                "severity": e.severity,
                                "message": e.message,
                                "source": e.source,
                                "code": e.code,
                            })
                        })
                        .collect::<Vec<_>>(),
                },
            });
            if out_tx.send(message).await.is_err() {
                break;
            }
        }
    }
}

/// Route one parsed client message: requests are answered from spawned
/// tasks (concurrent in flight), notifications are applied in arrival
/// order, and responses complete pending server-to-client requests.
/// The `initialized` notification is dropped because the manager owns
/// the handshake.
async fn dispatch_client_message(
    session_id: &str,
    client_id: &str,
    value: Value,
    out_tx: mpsc::Sender<Value>,
) {
    let method = value
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_string);
    let msg_id = value.get("id").cloned();
    let params = value.get("params").cloned().unwrap_or(Value::Null);
    match (method, msg_id) {
        (Some(method), Some(id_value)) => {
            let session_id = session_id.to_string();
            tokio::spawn(async move {
                let result = if method == "initialize" {
                    manager().initialize(&session_id, params).await
                } else {
                    manager().call(&session_id, &method, &params).await
                };
                let reply = match result {
                    Ok(result) => json!({"jsonrpc": "2.0", "id": id_value, "result": result}),
                    Err(err) => json!({
                        "jsonrpc": "2.0",
                        "id": id_value,
                        "error": {"code": -32603, "message": err.to_string()},
                    }),
                };
                let _ = out_tx.send(reply).await;
            });
        }
        (Some(method), None) => {
            if method == "initialized" {
                return;
            }
            if method == "$/cancelRequest" {
                if let Some(id_value) = params.get("id") {
                    if let Ok(request_id) = wf_lsp::jsonrpc::RequestId::from_value(id_value) {
                        manager().cancel_request(session_id, &request_id).await;
                    }
                }
                return;
            }
            if let Err(err) = manager()
                .notify_from_client(session_id, Some(client_id), &method, &params)
                .await
            {
                tracing::debug!(error = %err, method = %method, "LSP notification forwarding failed");
            }
        }
        (None, Some(id_value)) => {
            let outcome = match value.get("error") {
                Some(error) => {
                    let message = error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("client answered a server request with an error");
                    Err(wf_api::lsp::LspApiError::Unavailable(message.to_string()))
                }
                None => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
            };
            if let Ok(request_id) = wf_lsp::jsonrpc::RequestId::from_value(&id_value) {
                manager().resolve_client_response(session_id, &request_id, outcome);
            }
        }
        (None, None) => {}
    }
}
