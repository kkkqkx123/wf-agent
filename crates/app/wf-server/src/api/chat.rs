//! Chat domain: the tool-free multi-turn chat executor.
//!
//! One endpoint runs one chat turn. The turn belongs to a session: the
//! session id anchors the conversation, so a session continues where the
//! previous turn left off and its transcript can be replayed.

pub(crate) mod starters;

use axum::extract::{Extension, Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{broadcast, mpsc};
use utoipa::{IntoParams, ToSchema};

use crate::directory::{scope_dir, DirectoryScope};
use crate::envelope::{error_response, ok};
use crate::router::ApiState;
use crate::sse::{execution_frames, sse_response};

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/chat/stream", post(handle_chat_stream))
        .route("/chat/sessions/{id}/fork", post(handle_fork_session))
        .route(
            "/chat/sessions/{id}/context-status",
            get(handle_context_status),
        )
        .route("/chat/sessions/{id}/cancel", post(handle_cancel_chat_turn))
        .route("/chat/sessions/{id}/turn-stream", get(handle_turn_stream))
        .route(
            "/chat/sessions/{id}/anchors",
            get(handle_list_chat_anchors).post(handle_create_chat_anchor),
        )
        .route(
            "/chat/sessions/{id}/anchors/{anchor_id}",
            delete(handle_delete_chat_anchor),
        )
        .merge(starters::routes())
}

/// Wire body of `/chat/stream`.
#[derive(Deserialize, ToSchema)]
pub struct ChatRunBody {
    /// LLM profile id that serves the turn.
    profile_id: String,
    /// The user text of this turn.
    message: String,
    /// Session anchor of the conversation. Absent starts a new session.
    #[serde(default)]
    session_id: Option<String>,
    /// Structured image payload of the turn. Absent stays a pure-text turn.
    #[serde(default)]
    #[schema(value_type = Option<Vec<serde_json::Value>>)]
    images: Option<Vec<wf_types::message::UserImageInput>>,
    /// Structured text attachments of the turn. Validated like the agent
    /// channel, then re-inlined with attributes for storage.
    #[serde(default)]
    #[schema(value_type = Option<Vec<serde_json::Value>>)]
    attachments: Option<Vec<wf_types::message::UserTextAttachment>>,
    /// Per-turn generation override merged over profile generation.
    /// Strictly parsed; malformed values are a hard validation error.
    #[serde(default)]
    #[schema(value_type = Option<serde_json::Value>)]
    generation: Option<serde_json::Value>,
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/stream",
    tag = "chat",
    request_body = ChatRunBody,
    responses(
        (status = 200, description = "Server-sent events stream", content_type = "text/event-stream"),
        (status = 400, description = "Invalid request body", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_chat_stream(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Json(body): Json<ChatRunBody>,
) -> Response {
    let attachments = body.attachments.unwrap_or_default();
    if let Err(reason) = wf_types::message::validate_user_attachments(&attachments) {
        return error_response(wf_api::ApiError::Validation(format!(
            "chat attachments are invalid: {reason}"
        )));
    }
    let message = wf_types::message::format_attachments_for_storage(&body.message, &attachments);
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
    let params = wf_api::chat::ChatTurnParams {
        profile_id: body.profile_id,
        message,
        generation,
        images: body.images.unwrap_or_default(),
        session_id: body.session_id,
        directory: scope_dir(&scope).map(|dir| dir.to_string_lossy().into_owned()),
    };
    match wf_api::chat::stream(&state.ctx, params).await {
        Ok(stream) => sse_response(execution_frames(stream)),
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
pub(crate) struct ForkPath {
    /// Source chat session the fork is taken from.
    id: String,
}

/// Wire body of `/chat/sessions/{id}/fork`.
#[derive(Deserialize, ToSchema)]
pub struct ForkSessionBody {
    /// Owning directory of the fork. Absent inherits the source session's.
    #[serde(default)]
    directory: Option<String>,
    /// Tree branch to activate in the fork. Absent keeps the source leaf.
    #[serde(default)]
    source_node: Option<String>,
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/fork",
    tag = "chat",
    params(ForkPath),
    request_body = ForkSessionBody,
    responses(
        (status = 200, description = "Forked session id", body = serde_json::Value),
        (status = 404, description = "Session not found", body = crate::envelope::ErrorResponse),
        (status = 409, description = "Session is empty", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_fork_session(
    State(state): State<ApiState>,
    Path(path): Path<ForkPath>,
    Json(body): Json<ForkSessionBody>,
) -> Response {
    match wf_api::chat::fork_any_session(&state.ctx, &path.id, body.source_node, body.directory)
        .await
    {
        Ok(forked_id) => ok(json!({
            "session_id": forked_id,
            "source_session_id": path.id,
        }))
        .into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/chat/sessions/{id}/context-status",
    tag = "chat",
    params(ForkPath),
    responses(
        (status = 200, description = "Bounded-context report", body = serde_json::Value),
        (status = 404, description = "Session not found", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_context_status(
    State(state): State<ApiState>,
    Path(path): Path<ForkPath>,
) -> Response {
    match wf_api::chat::chat_context_status(&state.ctx, &path.id).await {
        Ok(status) => match serde_json::to_value(&status) {
            Ok(value) => crate::envelope::ok(value).into_response(),
            Err(error) => {
                crate::envelope::error_response(wf_api::ApiError::execution(error.to_string()))
            }
        },
        Err(error) => crate::envelope::error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/cancel",
    tag = "chat",
    params(ForkPath),
    responses(
        (status = 200, description = "Cancel accepted", body = serde_json::Value),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_cancel_chat_turn(
    State(state): State<ApiState>,
    Path(path): Path<ForkPath>,
) -> Response {
    let cancelled = wf_api::chat::cancel_chat_turn(&state.ctx, &path.id);
    crate::envelope::ok(serde_json::json!({
        "session_id": path.id,
        "cancelled": cancelled,
    }))
    .into_response()
}

/// Query of the turn replay endpoint: frames already observed by the client.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct TurnStreamQuery {
    /// Replay starts after this frame index. Absent replays the whole turn.
    #[serde(default)]
    since: Option<u64>,
}

#[utoipa::path(
    get,
    path = "/api/v1/chat/sessions/{id}/turn-stream",
    tag = "chat",
    params(ForkPath, TurnStreamQuery),
    responses(
        (status = 200, description = "Buffered frames plus live tail", content_type = "text/event-stream"),
        (status = 404, description = "No turn recorded for the session", body = crate::envelope::ErrorResponse),
        (status = 409, description = "Replay cursor outside the retained window", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_turn_stream(
    State(state): State<ApiState>,
    Path(path): Path<ForkPath>,
    Query(query): Query<TurnStreamQuery>,
) -> Response {
    use crate::sse::{execution_frames, sse_response};
    let since = query.since.unwrap_or(0);
    let Some(replay) = state.ctx.chat_turns.replay(&path.id, since).await else {
        return crate::envelope::error_response(wf_api::ApiError::not_found("chat turn", &path.id));
    };
    let replay = match replay {
        Ok(replay) => replay,
        Err(_) => {
            return crate::envelope::error_response(wf_api::ApiError::Conflict(
                "turn buffer moved past the replay cursor; refresh the conversation instead"
                    .to_string(),
            ));
        }
    };
    let (tx, rx) = mpsc::channel(256);
    tokio::spawn(async move {
        for (_, event) in replay.frames {
            if tx.send(event).await.is_err() {
                return;
            }
        }
        if replay.terminal {
            return;
        }
        let mut live = replay.live;
        loop {
            match live.recv().await {
                Ok(event) => {
                    let terminal = wf_api::chat::replay::is_terminal(&event);
                    if tx.send(event).await.is_err() {
                        return;
                    }
                    if terminal {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => return,
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    });
    sse_response(execution_frames(
        wf_api::infra::stream::ExecutionEventStream::new(rx),
    ))
}

/// Wire body of `POST /chat/sessions/{id}/anchors`. The position is
/// shape-dependent: `node_id` anchors a tree path prefix, `end_message_id`
/// (with optional `start_message_id`) anchors a linear history range.
#[derive(Deserialize, ToSchema)]
pub struct ChatAnchorBody {
    /// Tree node ending the anchored prefix. Takes the tree entrypoint.
    #[serde(default)]
    node_id: Option<String>,
    /// First covered linear message. Absent covers from the first message.
    #[serde(default)]
    start_message_id: Option<String>,
    /// Last covered linear message. Required for the linear entrypoint.
    #[serde(default)]
    end_message_id: Option<String>,
    /// Caller-written summary of the covered segment. Never model-generated.
    #[serde(default)]
    summary: String,
    /// Who defined the anchor. Empty defaults to `user`.
    #[serde(default)]
    author: String,
}

#[utoipa::path(
    get,
    path = "/api/v1/chat/sessions/{id}/anchors",
    tag = "chat",
    params(ForkPath),
    responses(
        (status = 200, description = "Session anchors, oldest first", body = Vec<wf_types::message::anchors::Anchor>),
        (status = 404, description = "Session not found", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_chat_anchors(
    State(state): State<ApiState>,
    Path(path): Path<ForkPath>,
) -> Response {
    let shape = wf_api::conversation::store::session_shape(&state.ctx, &path.id).await;
    match shape {
        Some(wf_types::conversation::SessionShape::Tree) => {
            match wf_api::conversation::anchors::list_tree_anchors(&state.ctx, &path.id).await {
                Ok(anchors) => ok(anchors).into_response(),
                Err(error) => error_response(error),
            }
        }
        _ => match wf_api::chat::anchors::list_anchors(&state.ctx, &path.id).await {
            Ok(anchors) => ok(anchors).into_response(),
            Err(error) => error_response(error),
        },
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/chat/sessions/{id}/anchors",
    tag = "chat",
    params(ForkPath),
    request_body = ChatAnchorBody,
    responses(
        (status = 200, description = "Created anchor", body = wf_types::message::anchors::Anchor),
        (status = 400, description = "Invalid range or empty summary", body = crate::envelope::ErrorResponse),
        (status = 404, description = "Session or position not found", body = crate::envelope::ErrorResponse),
        (status = 409, description = "Range overlaps an existing anchor", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_create_chat_anchor(
    State(state): State<ApiState>,
    Path(path): Path<ForkPath>,
    Json(body): Json<ChatAnchorBody>,
) -> Response {
    if let Some(node_id) = body.node_id {
        return match wf_api::conversation::anchors::create_tree_anchor(
            &state.ctx,
            &path.id,
            node_id,
            body.summary,
            body.author,
        )
        .await
        {
            Ok(anchor) => ok(anchor).into_response(),
            Err(error) => error_response(error),
        };
    }
    let Some(end_message_id) = body.end_message_id else {
        return error_response(wf_api::ApiError::Validation(
            "anchor requires node_id (tree) or end_message_id (linear)".to_string(),
        ));
    };
    match wf_api::chat::anchors::create_anchor(
        &state.ctx,
        &path.id,
        body.start_message_id,
        end_message_id,
        body.summary,
        body.author,
    )
    .await
    {
        Ok(anchor) => ok(anchor).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/chat/sessions/{id}/anchors/{anchor_id}",
    tag = "chat",
    params(ForkPath, AnchorPath),
    responses(
        (status = 200, description = "Whether an anchor was removed", body = serde_json::Value),
        (status = 404, description = "Session not found", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_chat_anchor(
    State(state): State<ApiState>,
    Path(path): Path<AnchorPath>,
) -> Response {
    let shape = wf_api::conversation::store::session_shape(&state.ctx, &path.id).await;
    let removed = match shape {
        Some(wf_types::conversation::SessionShape::Tree) => {
            wf_api::conversation::anchors::delete_tree_anchor(&state.ctx, &path.id, &path.anchor_id)
                .await
        }
        _ => wf_api::chat::anchors::delete_anchor(&state.ctx, &path.id, &path.anchor_id).await,
    };
    match removed {
        Ok(deleted) => ok(json!({ "deleted": deleted })).into_response(),
        Err(error) => error_response(error),
    }
}

/// Path of one session anchor.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
pub(crate) struct AnchorPath {
    /// Session the anchor belongs to.
    id: String,
    /// Anchor to remove.
    anchor_id: String,
}
