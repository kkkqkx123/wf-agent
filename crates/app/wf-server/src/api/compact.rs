//! Manual compaction route: `POST /agent-loops/{id}/compact`, plus the
//! manual folding-anchor routes for live agent loops.
//!
//! Drives the compaction engine bound to a live agent loop through the shared
//! `wf-api::compaction` face. Ownership is checked like every other
//! execution control route; a missing loop is a not-found error.

use axum::extract::{Extension, Path, State};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::envelope::{error_response, ok};
use crate::extract::IdPath;
use crate::router::ApiState;

/// Wire body of `POST /agent-loops/{id}/compact`.
#[derive(Deserialize, ToSchema, Default)]
pub struct CompactBody {
    /// Optional free-form reason recorded in the audit trail.
    #[serde(default)]
    pub reason: String,
}

/// Wire response of a manual compaction. Mirrors the shared face result so
/// the OpenAPI schema can be derived here without pulling `utoipa` into the
/// API crate.
#[derive(Serialize, ToSchema)]
pub struct CompactResponse {
    pub applied: bool,
    pub kind: String,
    pub engine: Option<String>,
    pub detail: String,
    #[serde(default)]
    pub pruned_anchors: Vec<String>,
    pub tokens_before: Option<u64>,
    pub tokens_after: Option<u64>,
}

impl From<wf_api::compaction::CompactResult> for CompactResponse {
    fn from(result: wf_api::compaction::CompactResult) -> Self {
        Self {
            applied: result.applied,
            kind: result.kind,
            engine: result.engine,
            detail: result.detail,
            pruned_anchors: result.pruned_anchors,
            tokens_before: result.tokens_before,
            tokens_after: result.tokens_after,
        }
    }
}

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/agent-loops/{id}/compact", post(handle_compact))
        .route(
            "/agent-loops/{id}/anchors",
            get(handle_list_loop_anchors).post(handle_create_loop_anchor),
        )
        .route(
            "/agent-loops/{id}/anchors/{anchor_id}",
            delete(handle_delete_loop_anchor),
        )
}

#[utoipa::path(
    post,
    path = "/api/v1/agent-loops/{id}/compact",
    tag = "agent",
    params(IdPath),
    request_body = CompactBody,
    responses(
        (status = 200, description = "Manual compaction result", body = crate::envelope::ApiEnvelope<CompactResponse>),
        (status = 400, description = "Invalid request", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_compact(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Path(path): Path<IdPath>,
    Json(body): Json<CompactBody>,
) -> impl IntoResponse {
    if let Err(e) = crate::directory::require_agent_owner(&state.ctx, &scope, &path.id).await {
        return error_response(e);
    }
    let params = wf_api::compaction::CompactParams {
        loop_id: path.id,
        reason: body.reason,
    };
    match wf_api::compaction::compact_now(&state.ctx, params).await {
        Ok(result) => ok(CompactResponse::from(result)).into_response(),
        Err(e) => error_response(e),
    }
}

/// Wire body of `POST /agent-loops/{id}/anchors`. The position is one
/// of two forms: sequence coordinates (`start_seq`/`end_seq`) or message
/// ids (`end_message_id`, optional `start_message_id` covering from the
/// first message). Surfaces use message ids and never see sequences.
#[derive(Deserialize, ToSchema)]
pub struct LoopAnchorBody {
    /// First covered sequence of the loop session. Requires `end_seq`.
    #[serde(default)]
    start_seq: Option<u64>,
    /// Last covered sequence of the loop session. Requires `start_seq`.
    #[serde(default)]
    end_seq: Option<u64>,
    /// First covered message. Absent covers from the first message.
    #[serde(default)]
    start_message_id: Option<String>,
    /// Last covered message. Takes the message-id entrypoint.
    #[serde(default)]
    end_message_id: Option<String>,
    /// Caller-written summary of the covered segment. Never model-generated.
    #[serde(default)]
    summary: String,
    /// Who defined the anchor. Empty defaults to `user`.
    #[serde(default)]
    author: String,
}

/// Path of one loop anchor.
#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Path)]
pub(crate) struct LoopAnchorPath {
    /// Live agent loop the anchor belongs to.
    id: String,
    /// Anchor to remove.
    anchor_id: String,
}

#[utoipa::path(
    get,
    path = "/api/v1/agent-loops/{id}/anchors",
    tag = "agent",
    params(IdPath),
    responses(
        (status = 200, description = "Loop anchors with message ids, oldest first", body = Vec<wf_types::message::anchors::AnchorView>),
        (status = 404, description = "Loop not found", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_loop_anchors(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    if let Err(e) = crate::directory::require_agent_owner(&state.ctx, &scope, &path.id).await {
        return error_response(e);
    }
    // Views resolve ranges back to message ids so surfaces address
    // history purely by message id.
    match wf_api::compaction::list_loop_anchor_views(&state.ctx, &path.id).await {
        Ok(anchors) => ok(anchors).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/agent-loops/{id}/anchors",
    tag = "agent",
    params(IdPath),
    request_body = LoopAnchorBody,
    responses(
        (status = 200, description = "Created anchor", body = wf_types::message::anchors::Anchor),
        (status = 400, description = "Invalid range or empty summary", body = crate::envelope::ErrorResponse),
        (status = 404, description = "Loop not found", body = crate::envelope::ErrorResponse),
        (status = 409, description = "Range overlaps an existing anchor", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_create_loop_anchor(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Path(path): Path<IdPath>,
    Json(body): Json<LoopAnchorBody>,
) -> impl IntoResponse {
    if let Err(e) = crate::directory::require_agent_owner(&state.ctx, &scope, &path.id).await {
        return error_response(e);
    }
    if let Some(end_message_id) = body.end_message_id {
        return match wf_api::compaction::anchor_loop_messages(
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
            Err(e) => error_response(e),
        };
    }
    let (Some(start_seq), Some(end_seq)) = (body.start_seq, body.end_seq) else {
        return error_response(wf_api::ApiError::Validation(
            "anchor requires start_seq/end_seq or end_message_id".to_string(),
        ));
    };
    match wf_api::compaction::anchor_loop_range(
        &state.ctx,
        &path.id,
        start_seq,
        end_seq,
        body.summary,
        body.author,
    )
    .await
    {
        Ok(anchor) => ok(anchor).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/agent-loops/{id}/anchors/{anchor_id}",
    tag = "agent",
    params(IdPath, LoopAnchorPath),
    responses(
        (status = 200, description = "Whether an anchor was removed", body = serde_json::Value),
        (status = 404, description = "Loop not found", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_loop_anchor(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Path(path): Path<LoopAnchorPath>,
) -> impl IntoResponse {
    if let Err(e) = crate::directory::require_agent_owner(&state.ctx, &scope, &path.id).await {
        return error_response(e);
    }
    match wf_api::compaction::remove_loop_anchor(&state.ctx, &path.id, &path.anchor_id).await {
        Ok(deleted) => ok(serde_json::json!({ "deleted": deleted })).into_response(),
        Err(e) => error_response(e),
    }
}
