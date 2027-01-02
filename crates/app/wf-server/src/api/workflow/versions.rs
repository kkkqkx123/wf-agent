//! Workflow version surface: version listing / retrieval / save and
//! rollback. Split from `api_workflows` to keep the workflow surface at a
//! maintainable file size.

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};

use wf_api::WorkflowDefinition;

use crate::api::definition::write_guard::require_write_guard;
use crate::envelope::{error_response, ok};
use crate::extract::{IdPath, IdVersionPath};
use crate::router::ApiState;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route(
            "/workflows/{id}/versions",
            get(handle_list_versions).post(handle_save_version),
        )
        .route(
            "/workflows/{id}/versions/{version}",
            get(handle_get_version).delete(handle_delete_version),
        )
        .route(
            "/workflows/{id}/versions/increment",
            post(handle_increment_version),
        )
        .route(
            "/workflows/{id}/versions/prune",
            post(handle_prune_versions),
        )
        .route("/workflows/{id}/rollback", post(handle_rollback_workflow))
}

#[utoipa::path(
    get,
    path = "/api/v1/workflows/{id}/versions",
    tag = "workflow",
    params(IdPath),
    responses((status = 200, description = "Version list: array of full workflow definitions (free-form; backend stores no frontend coordinates)", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_versions(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::workflow::list_workflow_versions(&state.ctx, &path.id).await {
        Ok(versions) => ok(versions).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/workflows/{id}/versions/{version}",
    tag = "workflow",
    params(IdVersionPath),
    responses((status = 200, description = "Version detail: full workflow definition (free-form)", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_version(
    State(state): State<ApiState>,
    Path(path): Path<IdVersionPath>,
) -> impl IntoResponse {
    match wf_api::workflow::get_workflow_version(&state.ctx, &path.id, &path.version).await {
        Ok(version) => ok(version).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/workflows/{id}/versions/{version}",
    tag = "workflow",
    params(IdVersionPath),
    responses((status = 200, description = "Version deleted"), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_version(
    State(state): State<ApiState>,
    Path(path): Path<IdVersionPath>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "workflow", &path.id).await {
        return response;
    }
    match wf_api::workflow::delete_workflow_version(&state.ctx, &path.id, &path.version).await {
        Ok(deleted) => ok(deleted).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct SaveVersionBody {
    version: String,
    #[schema(value_type = Object)]
    workflow: WorkflowDefinition,
}

#[utoipa::path(
    post,
    path = "/api/v1/workflows/{id}/versions",
    tag = "workflow",
    params(IdPath),
    request_body = SaveVersionBody,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_save_version(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
    Json(body): Json<SaveVersionBody>,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "workflow", &path.id).await {
        return response;
    }
    match wf_api::workflow::save_workflow_version(
        &state.ctx,
        &path.id,
        &body.version,
        &body.workflow,
    )
    .await
    {
        Ok(()) => ok(body.version).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct RollbackBody {
    version: String,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct IncrementVersionQuery {
    level: Option<String>,
}

#[derive(Deserialize, Default, ToSchema)]
#[serde(default)]
pub(crate) struct IncrementVersionBody {
    #[schema(value_type = Object)]
    changes: wf_api::workflow::WorkflowChanges,
    keep_original: bool,
}

/// Semantic-version increment through `wf-api::create_versioned_update`:
/// applies optional field-level changes and bumps the version, optionally
/// preserving the pre-update definition as a named version.
#[utoipa::path(
    post,
    path = "/api/v1/workflows/{id}/versions/increment",
    tag = "workflow",
    params(IdPath, IncrementVersionQuery),
    request_body = IncrementVersionBody,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_increment_version(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
    Query(query): Query<IncrementVersionQuery>,
    Json(body): Json<IncrementVersionBody>,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "workflow", &path.id).await {
        return response;
    }
    let strategy = match query.level.as_deref() {
        None | Some("patch") => wf_api::workflow::VersionStrategy::Patch,
        Some("minor") => wf_api::workflow::VersionStrategy::Minor,
        Some("major") => wf_api::workflow::VersionStrategy::Major,
        Some(other) => {
            return crate::envelope::err(crate::envelope::InvalidParams::validation(format!(
                "unsupported version level: {other}"
            )))
            .into_response()
        }
    };
    match wf_api::workflow::create_versioned_update(
        &state.ctx,
        &path.id,
        strategy,
        &body.changes,
        body.keep_original,
    )
    .await
    {
        Ok(version) => ok(version).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/workflows/{id}/rollback",
    tag = "workflow",
    params(IdPath),
    request_body = RollbackBody,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_rollback_workflow(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
    Json(body): Json<RollbackBody>,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "workflow", &path.id).await {
        return response;
    }
    match wf_api::workflow::rollback_workflow(&state.ctx, &path.id, &body.version).await {
        Ok(()) => ok(()).into_response(),
        Err(e) => error_response(e),
    }
}

/// Prune workflow snapshots under a retention policy. Protected
/// snapshots (current formal version, pinned references, newest of
/// each kind) always survive; the response lists exactly the labels
/// that were deleted.
#[utoipa::path(
    post,
    path = "/api/v1/workflows/{id}/versions/prune",
    operation_id = "post_workflows_id_versions_prune",
    tag = "workflow",
    params(IdPath),
    request_body = wf_types::SnapshotPrunePolicy,
    responses((status = 200, description = "Deleted snapshot labels", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_prune_versions(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
    Json(policy): Json<wf_types::SnapshotPrunePolicy>,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "workflow", &path.id).await {
        return response;
    }
    match wf_api::definition::draft::prune_definition_versions(
        &state.ctx,
        wf_api::definition::draft::DefinitionKind::Workflow,
        &path.id,
        &policy,
    )
    .await
    {
        Ok(deleted) => ok(deleted).into_response(),
        Err(e) => error_response(e),
    }
}
