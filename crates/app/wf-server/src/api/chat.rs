//! Chat domain: the tool-free multi-turn chat executor.
//!
//! One endpoint runs one chat turn. The turn belongs to a session: the
//! session id anchors the conversation, so a session continues where the
//! previous turn left off and its transcript can be replayed.

pub(crate) mod starters;

use axum::extract::{Extension, Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use utoipa::{IntoParams, ToSchema};

use crate::directory::{scope_dir, DirectoryScope};
use crate::envelope::{error_response, ok};
use crate::router::ApiState;
use crate::sse::{execution_frames, sse_response};

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/chat/stream", post(handle_chat_stream))
        .route("/chat/sessions/{id}/fork", post(handle_fork_session))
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
    let params = wf_api::chat::ChatTurnParams {
        profile_id: body.profile_id,
        message,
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
        (status = 409, description = "Session is empty or belongs to a conversation tree", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_fork_session(
    State(state): State<ApiState>,
    Path(path): Path<ForkPath>,
    Json(body): Json<ForkSessionBody>,
) -> Response {
    match wf_api::chat::fork_session(&state.ctx, &path.id, body.directory).await {
        Ok(forked_id) => ok(json!({
            "session_id": forked_id,
            "source_session_id": path.id,
        }))
        .into_response(),
        Err(error) => error_response(error),
    }
}
