//! Agent definition editing locks, sharing the definition lock store with
//! workflow locks via a kind dimension.

use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};

use crate::api::workflow::locks::{
    acquire_lock_response, heartbeat_lock_response, now_ms, release_lock_response,
};
use crate::envelope::ok;
use crate::extract::IdPath;
use crate::router::ApiState;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/agents/{id}/lock", get(handle_get_lock))
        .route("/agents/{id}/lock/acquire", post(handle_acquire_lock))
        .route("/agents/{id}/lock/heartbeat", post(handle_heartbeat_lock))
        .route("/agents/{id}/lock/release", post(handle_release_lock))
}

use crate::api::workflow::locks::{AcquireLockBody, OwnerBody};

#[utoipa::path(
    get,
    path = "/api/v1/agents/{id}/lock",
    operation_id = "get_agents_id_lock",
    tag = "agent",
    params(IdPath),
    responses((status = 200, description = "Current lease holder, null when unlocked", body = crate::envelope::ApiEnvelope<Option<crate::api::workflow::locks::LockView>>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_lock(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    ok(state.locks.current("agent", &path.id, now_ms())).into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/lock/acquire",
    operation_id = "post_agents_id_lock_acquire",
    tag = "agent",
    params(IdPath),
    request_body = AcquireLockBody,
    responses((status = 200, description = "Granted lease", body = crate::envelope::ApiEnvelope<crate::api::workflow::locks::LockView>), (status = 409, description = "Lease held by another editor", body = crate::envelope::ErrorResponse), (status = 400, description = "Missing owner id", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_acquire_lock(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    Json(body): Json<AcquireLockBody>,
) -> impl IntoResponse {
    acquire_lock_response(&state, "agent", &path.id, body).await
}

#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/lock/heartbeat",
    operation_id = "post_agents_id_lock_heartbeat",
    tag = "agent",
    params(IdPath),
    request_body = OwnerBody,
    responses((status = 200, description = "Active lease after renewal", body = crate::envelope::ApiEnvelope<crate::api::workflow::locks::LockView>), (status = 409, description = "Lease is no longer valid", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_heartbeat_lock(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    Json(body): Json<OwnerBody>,
) -> impl IntoResponse {
    heartbeat_lock_response(&state, "agent", &path.id, body).await
}

#[utoipa::path(
    post,
    path = "/api/v1/agents/{id}/lock/release",
    operation_id = "post_agents_id_lock_release",
    tag = "agent",
    params(IdPath),
    request_body = OwnerBody,
    responses((status = 200, description = "Remaining holder, null after a successful release", body = crate::envelope::ApiEnvelope<Option<crate::api::workflow::locks::LockView>>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_release_lock(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    Json(body): Json<OwnerBody>,
) -> impl IntoResponse {
    release_lock_response(&state, "agent", &path.id, body).await
}
