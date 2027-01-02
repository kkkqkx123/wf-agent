//! Trigger template version surface: version listing / retrieval / save
//! and rollback.

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};

use crate::api::definition::write_guard::require_write_guard;
use crate::envelope::{error_response, ok};
use crate::extract::{IdPath, IdVersionPath};
use crate::router::ApiState;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route(
            "/templates/trigger/{id}/versions",
            get(handle_list_versions).post(handle_save_version),
        )
        .route(
            "/templates/trigger/{id}/versions/{version}",
            get(handle_get_version).delete(handle_delete_version),
        )
        .route(
            "/templates/trigger/{id}/versions/increment",
            post(handle_increment_version),
        )
        .route(
            "/templates/trigger/{id}/versions/prune",
            post(handle_prune_versions),
        )
        .route("/templates/trigger/{id}/rollback", post(handle_rollback))
}

#[utoipa::path(
    get,
    path = "/api/v1/templates/trigger/{id}/versions",
    operation_id = "get_templates_trigger_id_versions",
    tag = "template",
    params(IdPath),
    responses((status = 200, description = "Trigger template version list", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_versions(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::trigger::version::list_trigger_template_versions(&state.ctx, &path.id).await {
        Ok(versions) => ok(versions).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/templates/trigger/{id}/versions/{version}",
    operation_id = "get_templates_trigger_id_versions_version",
    tag = "template",
    params(IdVersionPath),
    responses((status = 200, description = "Trigger template version detail", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_version(
    State(state): State<ApiState>,
    Path(path): Path<IdVersionPath>,
) -> impl IntoResponse {
    match wf_api::trigger::version::get_trigger_template_version(
        &state.ctx,
        &path.id,
        &path.version,
    )
    .await
    {
        Ok(version) => ok(version).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct SaveVersionBody {
    version: String,
    #[schema(value_type = Object)]
    template: wf_api::TriggerTemplateStorageMetadata,
}

#[utoipa::path(
    post,
    path = "/api/v1/templates/trigger/{id}/versions",
    operation_id = "post_templates_trigger_id_versions",
    tag = "template",
    params(IdPath),
    request_body = SaveVersionBody,
    responses((status = 200, description = "Trigger template version saved", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_save_version(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
    Json(body): Json<SaveVersionBody>,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "trigger", &path.id).await {
        return response;
    }
    match wf_api::trigger::version::save_trigger_template_version(
        &state.ctx,
        &path.id,
        &body.version,
        &body.template,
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

#[utoipa::path(
    post,
    path = "/api/v1/templates/trigger/{id}/rollback",
    operation_id = "post_templates_trigger_id_rollback",
    tag = "template",
    params(IdPath),
    request_body = RollbackBody,
    responses((status = 200, description = "Trigger template rolled back", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_rollback(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
    Json(body): Json<RollbackBody>,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "trigger", &path.id).await {
        return response;
    }
    match wf_api::trigger::version::rollback_trigger_template(&state.ctx, &path.id, &body.version)
        .await
    {
        Ok(()) => ok(()).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/templates/trigger/{id}/versions/{version}",
    operation_id = "delete_templates_trigger_id_versions_version",
    tag = "template",
    params(IdVersionPath),
    responses((status = 200, description = "Trigger template version deleted", body = crate::envelope::ApiEnvelope<bool>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_version(
    State(state): State<ApiState>,
    Path(path): Path<IdVersionPath>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "trigger", &path.id).await {
        return response;
    }
    match wf_api::trigger::version::delete_trigger_template_version(
        &state.ctx,
        &path.id,
        &path.version,
    )
    .await
    {
        Ok(deleted) => ok(deleted).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct IncrementTriggerVersionBody {
    #[schema(value_type = Object)]
    template: wf_api::TriggerTemplateStorageMetadata,
    #[serde(default)]
    keep_original: bool,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct IncrementTriggerVersionQuery {
    level: Option<String>,
}

/// Versioned update through `wf_api::trigger::version`: optionally
/// preserves the current template, bumps its business version by the
/// requested level, and saves the updated template.
#[utoipa::path(
    post,
    path = "/api/v1/templates/trigger/{id}/versions/increment",
    operation_id = "post_templates_trigger_id_versions_increment",
    tag = "template",
    params(IdPath, IncrementTriggerVersionQuery),
    request_body = IncrementTriggerVersionBody,
    responses((status = 200, description = "Trigger template version incremented", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_increment_version(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
    Query(query): Query<IncrementTriggerVersionQuery>,
    Json(body): Json<IncrementTriggerVersionBody>,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "trigger", &path.id).await {
        return response;
    }
    let strategy = match query.level.as_deref() {
        None | Some("patch") => wf_types::VersionStrategy::Patch,
        Some("minor") => wf_types::VersionStrategy::Minor,
        Some("major") => wf_types::VersionStrategy::Major,
        Some(other) => {
            return crate::envelope::err(crate::envelope::InvalidParams::validation(format!(
                "unsupported version level: {other}"
            )))
            .into_response()
        }
    };
    match wf_api::trigger::version::create_trigger_template_versioned_update(
        &state.ctx,
        &path.id,
        strategy,
        &body.template,
        body.keep_original,
    )
    .await
    {
        Ok(version) => ok(version).into_response(),
        Err(e) => error_response(e),
    }
}

/// Prune trigger template snapshots under a retention policy.
/// Protected snapshots (current formal version, pinned references,
/// newest of each kind) always survive; the response lists exactly
/// the labels that were deleted.
#[utoipa::path(
    post,
    path = "/api/v1/templates/trigger/{id}/versions/prune",
    operation_id = "post_templates_trigger_id_versions_prune",
    tag = "template",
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
    if let Err(response) = require_write_guard(&state, &headers, "trigger", &path.id).await {
        return response;
    }
    match wf_api::definition::draft::prune_definition_versions(
        &state.ctx,
        wf_api::definition::draft::DefinitionKind::Trigger,
        &path.id,
        &policy,
    )
    .await
    {
        Ok(deleted) => ok(deleted).into_response(),
        Err(e) => error_response(e),
    }
}
