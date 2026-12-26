//! Conversation branch tree endpoints.
//!
//! Two halves that no longer share a request: `/turns` starts a turn and returns
//! at once, `/stream` observes the session. A client that drops the stream keeps
//! the answer; a client that reconnects gets a snapshot plus whatever it missed.

use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use utoipa::{IntoParams, ToSchema};

use wf_types::events::{BaseEvent, EventType};

use crate::directory::{check_owner, scope_dir, DirectoryScope};
use crate::envelope::{error_response, ok};
use crate::router::ApiState;
use crate::sse::sse_response;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/chat/sessions", post(handle_create_session))
        .route(
            "/chat/sessions/{id}",
            get(handle_snapshot).delete(handle_delete_session),
        )
        .route("/chat/sessions/{id}/path", get(handle_path))
        .route("/chat/sessions/{id}/dirty", get(handle_dirty))
        .route("/chat/sessions/{id}/stream", get(handle_stream))
        .route("/chat/sessions/{id}/worktree", get(handle_session_worktree))
        .route(
            "/chat/sessions/{id}/worktree/cleanup",
            post(handle_cleanup_worktree),
        )
        .route(
            "/chat/sessions/{id}/worktree/promote",
            post(handle_promote_worktree),
        )
        .route("/chat/sessions/{id}/grafts", get(handle_grafts))
        .route("/chat/sessions/{id}/turns", post(handle_submit_turn))
        .route(
            "/chat/sessions/{id}/turns/{turn_id}/cancel",
            post(handle_cancel_turn),
        )
        .route("/chat/sessions/{id}/step", post(handle_step))
        .route(
            "/chat/sessions/{id}/step/{job_id}/cancel",
            post(handle_cancel_step),
        )
        .route("/chat/sessions/{id}/leaf", post(handle_set_leaf))
        .route("/chat/sessions/{id}/detach", post(handle_detach))
        .route("/chat/sessions/{id}/attach", post(handle_attach))
        .route(
            "/chat/sessions/{id}/nodes/{node_id}",
            delete(handle_delete_node),
        )
        .route(
            "/chat/sessions/{id}/nodes/{node_id}/insert-before",
            post(handle_insert_before),
        )
        .route(
            "/chat/sessions/{id}/nodes/{node_id}/splice",
            post(handle_splice),
        )
        .route(
            "/chat/sessions/{id}/nodes/{node_id}/reparent",
            post(handle_reparent),
        )
        .route(
            "/chat/sessions/{id}/nodes/{node_id}/content",
            post(handle_write_content),
        )
        .route(
            "/chat/sessions/{id}/nodes/{node_id}/edit",
            post(handle_edit_branch),
        )
        .route(
            "/chat/sessions/{id}/nodes/{node_id}/reply",
            post(handle_write_reply),
        )
        .route(
            "/chat/sessions/{id}/nodes/{node_id}/reply/discard",
            post(handle_discard_reply),
        )
        .route(
            "/chat/sessions/{id}/nodes/{node_id}/reply/restore",
            post(handle_restore_reply),
        )
        .route(
            "/chat/sessions/{id}/nodes/{node_id}/acknowledge",
            post(handle_acknowledge),
        )
        .route("/chat/sessions/{id}/undo", post(handle_undo))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
struct SessionPath {
    id: String,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
struct NodePath {
    id: String,
    node_id: String,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
struct TurnPath {
    id: String,
    turn_id: String,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct LeafQuery {
    #[serde(default)]
    leaf: Option<String>,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct StreamQuery {
    /// Replay events strictly newer than this timestamp.
    #[serde(default)]
    since: Option<i64>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct CreateBody {
    #[serde(default)]
    profile_id: Option<String>,
    /// Tools this session may use in a read-only tool round. Empty/absent keeps
    /// the plain streaming path.
    #[serde(default)]
    allowed_tools: Option<Vec<String>>,
    /// Workspace policy for the new session: `shared` (default) or `worktree`
    /// (detached Git worktree outside the source workspace).
    #[serde(default)]
    #[schema(value_type = Option<String>)]
    workspace_mode: Option<wf_types::workspace_collaboration::SessionWorkspaceMode>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct WorktreeCleanupBody {
    /// Force removal even when the worktree has uncommitted or unpromoted
    /// changes. Defaults to false, which reports the retained path.
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct TurnBody {
    #[serde(default)]
    profile_id: Option<String>,
    #[serde(default)]
    message: String,
    #[serde(default)]
    #[schema(value_type = Option<Vec<serde_json::Value>>)]
    images: Option<Vec<wf_types::message::UserImageInput>>,
    /// Parent node. Absent appends under the active leaf.
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    if_version: Option<u64>,
    /// Per-turn override of the session tool allow-list. Empty/absent falls
    /// back to the session-level list configured at creation.
    #[serde(default)]
    allowed_tools: Option<Vec<String>>,
    /// Per-turn generation override merged over profile generation. When
    /// present it also becomes the session-level override stored on the
    /// tree. Strictly parsed; malformed values are a hard error.
    #[serde(default)]
    #[schema(value_type = Option<serde_json::Value>)]
    generation: Option<serde_json::Value>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct StepBody {
    #[serde(default)]
    leaf: Option<String>,
    /// `single` (default) or `forward`.
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    stop_at: Option<String>,
    #[serde(default)]
    max_steps: Option<usize>,
    #[serde(default)]
    profile_id: Option<String>,
    #[serde(default)]
    if_version: Option<u64>,
    /// Regenerate this node instead of the first stale node on the path.
    #[serde(default)]
    node_id: Option<String>,
    /// `keep_human` (default) refuses to overwrite human-written bodies.
    #[serde(default)]
    policy: Option<String>,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
struct StepJobPath {
    id: String,
    job_id: String,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct LeafBody {
    node_id: String,
    #[serde(default)]
    if_version: Option<u64>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct InsertBody {
    text: String,
    /// Insert a premise instead of a turn.
    #[serde(default)]
    premise: bool,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    if_version: Option<u64>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ReparentBody {
    new_parent: String,
    #[serde(default)]
    if_version: Option<u64>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ContentBody {
    text: String,
    #[serde(default)]
    if_version: Option<u64>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct DetachBody {
    node_id: String,
    /// Copy the ancestors into the graft so the subtree keeps its freshness.
    /// Absent means carried, matching the default freshness-preserving mode.
    #[serde(default)]
    carry_prefix: Option<bool>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    if_version: Option<u64>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct AttachBody {
    graft_id: String,
    parent: String,
    /// Predecessor to replace. Absent links the subtree as a new child.
    #[serde(default)]
    replace: Option<String>,
    #[serde(default)]
    if_version: Option<u64>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct VersionBody {
    #[serde(default)]
    if_version: Option<u64>,
}

fn surgery(session_id: &str, if_version: Option<u64>) -> wf_api::conversation::SurgeryRequest {
    wf_api::conversation::SurgeryRequest {
        session_id: session_id.to_string(),
        if_version,
    }
}

/// Reject a session owned by another business directory.
///
/// The session routes share the ownership rule of the agent loop and unified
/// execution endpoints: an owned session is visible only to a request naming
/// the same directory, and an unowned session only to directory-less requests.
/// A mismatch reads as not-found so directories cannot be probed.
async fn guard_session(
    state: &ApiState,
    scope: &Option<DirectoryScope>,
    session_id: &str,
) -> Option<Response> {
    let directory = match wf_api::conversation::session_directory(&state.ctx, session_id).await {
        Ok(directory) => directory,
        Err(error) => return Some(error_response(error)),
    };
    if check_owner(scope, directory.as_deref()) {
        None
    } else {
        Some(error_response(wf_api::ApiError::not_found(
            "session", session_id,
        )))
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions",
    tag = "chat",
    request_body = CreateBody,
    responses((status = 200, description = "Session created", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_create_session(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Json(body): Json<CreateBody>,
) -> Response {
    match wf_api::conversation::create_session_with_workspace(
        &state.ctx,
        body.profile_id,
        scope_dir(&scope).map(|dir| dir.to_string_lossy().into_owned()),
        body.allowed_tools,
        body.workspace_mode.unwrap_or_default(),
    )
    .await
    {
        Ok(tree) => ok(json!({
            "session_id": tree.session_id,
            "tree_id": tree.id,
            "version": tree.version,
        }))
        .into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/chat/sessions/{id}/worktree",
    tag = "chat",
    params(SessionPath),
    responses(
        (status = 200, description = "Worktree binding and live diff summary", body = serde_json::Value),
        (status = 400, description = "Session is not worktree-isolated", body = crate::envelope::ErrorResponse),
        (status = 404, description = "Session not found", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
async fn handle_session_worktree(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<SessionPath>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::workspace::worktree_info(&state.ctx, &path.id).await {
        Ok(info) => ok(info).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/worktree/cleanup",
    tag = "chat",
    params(SessionPath),
    request_body = WorktreeCleanupBody,
    responses(
        (status = 200, description = "Worktree cleanup outcome", body = serde_json::Value),
        (status = 400, description = "Session is not worktree-isolated", body = crate::envelope::ErrorResponse),
        (status = 409, description = "Worktree operation failed", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
async fn handle_cleanup_worktree(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<SessionPath>,
    Json(body): Json<WorktreeCleanupBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::workspace::cleanup_session_worktree(&state.ctx, &path.id, body.force).await {
        Ok(outcome) => ok(outcome).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/worktree/promote",
    tag = "chat",
    params(SessionPath),
    responses(
        (status = 200, description = "Worktree patch promotion outcome", body = serde_json::Value),
        (status = 400, description = "Session is not worktree-isolated", body = crate::envelope::ErrorResponse),
        (status = 409, description = "Patch conflicts or promotion failed", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
async fn handle_promote_worktree(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<SessionPath>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::workspace::promote_session_worktree(&state.ctx, &path.id).await {
        Ok(outcome) => ok(outcome).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/chat/sessions/{id}",
    tag = "chat",
    params(SessionPath, LeafQuery),
    responses((status = 200, description = "Tree snapshot", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_snapshot(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<SessionPath>,
    Query(query): Query<LeafQuery>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::snapshot(&state.ctx, &path.id, query.leaf.as_deref()).await {
        Ok(snapshot) => ok(snapshot).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/chat/sessions/{id}/path",
    tag = "chat",
    params(SessionPath, LeafQuery),
    responses((status = 200, description = "Projected path", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_path(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<SessionPath>,
    Query(query): Query<LeafQuery>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::path_messages(&state.ctx, &path.id, query.leaf.as_deref()).await {
        Ok(entries) => ok(entries).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/chat/sessions/{id}/dirty",
    tag = "chat",
    params(SessionPath, LeafQuery),
    responses((status = 200, description = "Stale answers of one path", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_dirty(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<SessionPath>,
    Query(query): Query<LeafQuery>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::dirty_list(&state.ctx, &path.id, query.leaf.as_deref()).await {
        Ok(dirty) => ok(dirty).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/chat/sessions/{id}/grafts",
    tag = "chat",
    params(SessionPath),
    responses((status = 200, description = "Graft pool", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_grafts(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<SessionPath>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::list_grafts(&state.ctx, &path.id).await {
        Ok(grafts) => ok(grafts).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/turns",
    tag = "chat",
    params(SessionPath),
    request_body = TurnBody,
    responses((status = 202, description = "Turn accepted", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_submit_turn(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<SessionPath>,
    Json(body): Json<TurnBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    let generation: Option<wf_types::llm::generation::LlmGenerationParams> = match body.generation {
        None => None,
        Some(raw) => match serde_json::from_value(raw) {
            Ok(parsed) => Some(parsed),
            Err(error) => {
                return error_response(wf_api::ApiError::Validation(format!(
                    "invalid generation override: {error}"
                )))
            }
        },
    };
    let request = wf_api::conversation::TurnRequest {
        session_id: path.id,
        profile_id: body.profile_id,
        generation,
        message: body.message,
        images: body.images.unwrap_or_default(),
        parent: body.parent,
        if_version: body.if_version,
        directory: None,
        allowed_tools: body.allowed_tools.unwrap_or_default(),
    };
    match wf_api::conversation::submit_turn(state.ctx.clone(), request).await {
        Ok(handle) => (axum::http::StatusCode::ACCEPTED, ok(handle)).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/turns/{turn_id}/cancel",
    tag = "chat",
    params(TurnPath),
    responses((status = 200, description = "Cancellation result", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_cancel_turn(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<TurnPath>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    let cancelled = wf_api::conversation::cancel_turn(&path.id, Some(&path.turn_id)).await;
    ok(json!({ "cancelled": cancelled })).into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/step",
    tag = "chat",
    params(SessionPath),
    request_body = StepBody,
    responses((status = 202, description = "Stepping job accepted", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_step(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<SessionPath>,
    Json(body): Json<StepBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    let mode = match body.mode.as_deref() {
        None | Some("single") => wf_api::conversation::StepMode::Single,
        Some("forward") => wf_api::conversation::StepMode::Forward,
        Some(other) => {
            return error_response(wf_api::ApiError::Validation(format!(
                "unknown step mode '{other}'"
            )))
        }
    };
    let request = wf_api::conversation::StepRequest {
        session_id: path.id,
        leaf: body.leaf,
        mode,
        stop_at: body.stop_at,
        max_steps: body.max_steps.unwrap_or(0),
        profile_id: body.profile_id,
        if_version: body.if_version,
        node_id: body.node_id,
        policy: body.policy,
    };
    match wf_api::conversation::start_step(state.ctx.clone(), request).await {
        Ok(handle) => (axum::http::StatusCode::ACCEPTED, ok(handle)).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/step/{job_id}/cancel",
    tag = "chat",
    params(StepJobPath),
    responses((status = 200, description = "Cancellation result", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_cancel_step(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<StepJobPath>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    let cancelled = wf_api::conversation::cancel_turn(&path.id, Some(&path.job_id)).await;
    ok(json!({ "cancelled": cancelled })).into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/leaf",
    tag = "chat",
    params(SessionPath),
    request_body = LeafBody,
    responses((status = 200, description = "New tree version", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_set_leaf(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<SessionPath>,
    Json(body): Json<LeafBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::set_active_leaf(
        &state.ctx,
        surgery(&path.id, body.if_version),
        &body.node_id,
    )
    .await
    {
        Ok(version) => ok(json!({ "version": version })).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/nodes/{node_id}/insert-before",
    tag = "chat",
    params(NodePath),
    request_body = InsertBody,
    responses((status = 202, description = "Predecessor inserted", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_insert_before(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<NodePath>,
    Json(body): Json<InsertBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    let insert = wf_api::conversation::InsertRequest {
        text: body.text,
        premise: body.premise,
        label: body.label,
    };
    match wf_api::conversation::insert_before(
        &state.ctx,
        surgery(&path.id, body.if_version),
        &path.node_id,
        insert,
    )
    .await
    {
        Ok(outcome) => (axum::http::StatusCode::ACCEPTED, ok(outcome)).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/nodes/{node_id}/splice",
    tag = "chat",
    params(NodePath),
    request_body = VersionBody,
    responses((status = 200, description = "Predecessor removed", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_splice(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<NodePath>,
    Json(body): Json<VersionBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::splice_out(
        &state.ctx,
        surgery(&path.id, body.if_version),
        &path.node_id,
    )
    .await
    {
        Ok(change) => ok(change).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/nodes/{node_id}/reparent",
    tag = "chat",
    params(NodePath),
    request_body = ReparentBody,
    responses((status = 200, description = "Subtree moved", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_reparent(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<NodePath>,
    Json(body): Json<ReparentBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::reparent(
        &state.ctx,
        surgery(&path.id, body.if_version),
        &path.node_id,
        &body.new_parent,
    )
    .await
    {
        Ok(change) => ok(change).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/nodes/{node_id}/content",
    tag = "chat",
    params(NodePath),
    request_body = ContentBody,
    responses((status = 202, description = "User message replaced", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_write_content(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<NodePath>,
    Json(body): Json<ContentBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::write_user_content(
        &state.ctx,
        surgery(&path.id, body.if_version),
        &path.node_id,
        &body.text,
    )
    .await
    {
        Ok(change) => (axum::http::StatusCode::ACCEPTED, ok(change)).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/nodes/{node_id}/edit",
    tag = "chat",
    params(NodePath),
    request_body = ContentBody,
    responses((status = 202, description = "Sibling branch created", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_edit_branch(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<NodePath>,
    Json(body): Json<ContentBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::edit_branch(
        &state.ctx,
        surgery(&path.id, body.if_version),
        &path.node_id,
        &body.text,
    )
    .await
    {
        Ok(outcome) => (axum::http::StatusCode::ACCEPTED, ok(outcome)).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/nodes/{node_id}/reply",
    tag = "chat",
    params(NodePath),
    request_body = ContentBody,
    responses((status = 200, description = "Reply rewritten", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_write_reply(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<NodePath>,
    Json(body): Json<ContentBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::write_reply_body(
        &state.ctx,
        surgery(&path.id, body.if_version),
        &path.node_id,
        &body.text,
    )
    .await
    {
        Ok(change) => ok(change).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/nodes/{node_id}/reply/discard",
    tag = "chat",
    params(NodePath),
    request_body = VersionBody,
    responses((status = 200, description = "Reply discarded", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_discard_reply(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<NodePath>,
    Json(body): Json<VersionBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::discard_reply(
        &state.ctx,
        surgery(&path.id, body.if_version),
        &path.node_id,
    )
    .await
    {
        Ok(change) => ok(change).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/nodes/{node_id}/reply/restore",
    tag = "chat",
    params(NodePath),
    request_body = VersionBody,
    responses((status = 200, description = "Reply restored", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_restore_reply(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<NodePath>,
    Json(body): Json<VersionBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::restore_reply(
        &state.ctx,
        surgery(&path.id, body.if_version),
        &path.node_id,
    )
    .await
    {
        Ok(change) => ok(change).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/nodes/{node_id}/acknowledge",
    tag = "chat",
    params(NodePath),
    request_body = VersionBody,
    responses((status = 200, description = "Staleness acknowledged", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_acknowledge(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<NodePath>,
    Json(body): Json<VersionBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::acknowledge_reply(
        &state.ctx,
        surgery(&path.id, body.if_version),
        &path.node_id,
    )
    .await
    {
        Ok(change) => ok(change).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/undo",
    tag = "chat",
    params(SessionPath),
    request_body = VersionBody,
    responses(
        (status = 200, description = "Surgery undone", body = serde_json::Value),
        (status = 404, description = "No surgery to undo")
    ),
    security(("api_key" = []))
)]
async fn handle_undo(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<SessionPath>,
    Json(body): Json<VersionBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::undo_last(&state.ctx, surgery(&path.id, body.if_version)).await {
        Ok(change) => ok(change).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/detach",
    tag = "chat",
    params(SessionPath),
    request_body = DetachBody,
    responses((status = 201, description = "Subtree detached", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_detach(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<SessionPath>,
    Json(body): Json<DetachBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::detach_subtree(
        &state.ctx,
        surgery(&path.id, body.if_version),
        &body.node_id,
        body.carry_prefix.unwrap_or(true),
        body.label,
    )
    .await
    {
        Ok(view) => (axum::http::StatusCode::CREATED, ok(view)).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/attach",
    tag = "chat",
    params(SessionPath),
    request_body = AttachBody,
    responses((status = 200, description = "Subtree attached", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_attach(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<SessionPath>,
    Json(body): Json<AttachBody>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    // A graft from another session must be visible to the same directory
    // scope, otherwise a caller could mount grafts across directories.
    if let Ok(graft) = wf_api::conversation::store::load_graft(&state.ctx, &body.graft_id).await {
        if graft.session_id != path.id {
            if let Some(response) =
                guard_session(&state, &scope, &graft.session_id.to_string()).await
            {
                return response;
            }
        }
    }
    match wf_api::conversation::attach_graft(
        &state.ctx,
        surgery(&path.id, body.if_version),
        &body.graft_id,
        &body.parent,
        body.replace.as_deref(),
    )
    .await
    {
        Ok(view) => ok(view).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/chat/sessions/{id}/nodes/{node_id}",
    tag = "chat",
    params(NodePath),
    responses((status = 200, description = "Subtree soft-deleted", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_delete_node(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<NodePath>,
    Query(query): Query<VersionQuery>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::delete_node(
        &state.ctx,
        surgery(&path.id, query.if_version),
        &path.node_id,
    )
    .await
    {
        Ok(change) => ok(change).into_response(),
        Err(error) => error_response(error),
    }
}

#[derive(Deserialize)]
struct VersionQuery {
    #[serde(default)]
    if_version: Option<u64>,
}

#[utoipa::path(
    delete,
    path = "/api/v1/chat/sessions/{id}",
    tag = "chat",
    params(SessionPath, LeafQuery),
    responses((status = 200, description = "Session deleted", body = serde_json::Value)),
    security(("api_key" = []))
)]
async fn handle_delete_session(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<SessionPath>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    match wf_api::conversation::delete_session(&state.ctx, &path.id).await {
        Ok(()) => ok(json!({ "deleted": true })).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/chat/sessions/{id}/stream",
    tag = "chat",
    params(SessionPath, StreamQuery),
    responses((status = 200, description = "Session event stream", content_type = "text/event-stream")),
    security(("api_key" = []))
)]
async fn handle_stream(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Path(path): Path<SessionPath>,
    Query(query): Query<StreamQuery>,
) -> Response {
    if let Some(response) = guard_session(&state, &scope, &path.id).await {
        return response;
    }
    // The snapshot is the authority: a subscriber that missed events still sees
    // the tree as it is, so a lagging stream never leaves the client guessing.
    let snapshot = match wf_api::conversation::snapshot(&state.ctx, &path.id, None).await {
        Ok(snapshot) => snapshot,
        Err(error) => return error_response(error),
    };
    let events = match wf_api::conversation::subscribe(
        state.ctx.clone(),
        path.id.clone(),
        query.since,
    )
    .await
    {
        Ok(events) => events,
        Err(error) => return error_response(error),
    };
    let head = serde_json::to_string(&snapshot).unwrap_or_default();
    let head_frame = format!("event: session.snapshot\ndata: {head}\n\n");
    let stream =
        futures::stream::once(async move { Ok::<Bytes, Infallible>(Bytes::from(head_frame)) })
            .chain(events.map(|event| {
                let (name, payload) = frame_of(&event);
                Ok::<Bytes, Infallible>(Bytes::from(format!("event: {name}\ndata: {payload}\n\n")))
            }));
    sse_response(Box::pin(stream))
}

/// Map an event onto the wire frame name and payload.
///
/// One `LlmStreamChunk` carries three different frames, told apart by `kind`, so
/// the delta/usage frame names stay the ones the existing front-end accumulator
/// already understands.
fn frame_of(event: &BaseEvent) -> (&'static str, String) {
    let metadata = event.metadata.clone().unwrap_or_default();
    let kind = metadata
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let reason = metadata
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let name = match event.r#type {
        EventType::ConversationTurnStarted => "turn.started",
        EventType::ConversationTurnCompleted => "turn.completed",
        EventType::ConversationTurnFailed => {
            if reason == "cancelled" {
                "turn.cancelled"
            } else {
                "turn.failed"
            }
        }
        EventType::LlmStreamChunk => match kind {
            "reasoning" => "turn.reasoning",
            _ => "turn.delta",
        },
        EventType::LlmStreamDone => "turn.usage",
        EventType::ConversationTurnTool => "turn.tool",
        EventType::ConversationTreeChanged => "tree.changed",
        EventType::ConversationDirtyChanged => "dirty.changed",
        EventType::ConversationStepStarted => "step.started",
        EventType::ConversationStepCompleted => match reason {
            "step" => "step.progress",
            "completed" | "done" => "step.completed",
            _ => "step.stopped",
        },
        EventType::WorkspaceFileConflict => "workspace.conflict",
        EventType::WorkspaceLockChanged => "workspace.lock",
        EventType::WorkspaceSessionChanged => "workspace.session",
        EventType::WorkspaceChangeRecorded => "workspace.change",
        _ => "session.event",
    };
    let payload = serde_json::to_string(&metadata).unwrap_or_else(|_| "{}".to_string());
    (name, payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use wf_types::Id;

    fn event(event_type: EventType, metadata: Value) -> BaseEvent {
        BaseEvent {
            id: Id::from("event-1".to_string()),
            r#type: event_type,
            timestamp: 10,
            event_name: None,
            workflow_id: None,
            execution_id: None,
            agent_loop_id: None,
            metadata: Some(
                metadata
                    .as_object()
                    .expect("object metadata")
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect::<HashMap<_, _>>(),
            ),
        }
    }

    #[test]
    fn surgery_preserves_version_condition() {
        let request = surgery("session-1", Some(7));
        assert_eq!(request.session_id, "session-1");
        assert_eq!(request.if_version, Some(7));

        let request = surgery("session-2", None);
        assert_eq!(request.session_id, "session-2");
        assert_eq!(request.if_version, None);
    }

    #[test]
    fn stream_frames_distinguish_cancellation_reason_and_chunk_kind() {
        let cancelled = event(
            EventType::ConversationTurnFailed,
            json!({"reason": "cancelled", "turnId": "turn-1"}),
        );
        let (name, payload) = frame_of(&cancelled);
        assert_eq!(name, "turn.cancelled");
        assert_eq!(
            serde_json::from_str::<Value>(&payload).expect("payload"),
            json!({"reason": "cancelled", "turnId": "turn-1"})
        );

        let failed = event(
            EventType::ConversationTurnFailed,
            json!({"reason": "model-error"}),
        );
        assert_eq!(frame_of(&failed).0, "turn.failed");

        let reasoning = event(
            EventType::LlmStreamChunk,
            json!({"kind": "reasoning", "text": "thinking"}),
        );
        let (name, payload) = frame_of(&reasoning);
        assert_eq!(name, "turn.reasoning");
        assert!(payload.contains("thinking"));

        let delta = event(EventType::LlmStreamChunk, json!({"text": "answer"}));
        assert_eq!(frame_of(&delta).0, "turn.delta");
    }

    #[test]
    fn step_frames_distinguish_progress_completion_and_stop() {
        let progress = event(
            EventType::ConversationStepCompleted,
            json!({"reason": "step"}),
        );
        assert_eq!(frame_of(&progress).0, "step.progress");

        let completed = event(
            EventType::ConversationStepCompleted,
            json!({"reason": "completed"}),
        );
        assert_eq!(frame_of(&completed).0, "step.completed");

        let stopped = event(
            EventType::ConversationStepCompleted,
            json!({"reason": "interrupted"}),
        );
        assert_eq!(frame_of(&stopped).0, "step.stopped");
    }
}
