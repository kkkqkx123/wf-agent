//! Node template draft lifecycle: editable drafts that never execute
//! directly, publish preview validation, promotion to formal templates and
//! the Draft/Formal lifecycle view. Thin transport adapters over the
//! shared draft service at `wf-api::definition::draft`.

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use utoipa::IntoParams;

use crate::api::definition::drafts::{
    DraftDetailDoc, DraftSummaryDoc, DraftValidationDoc, LifecycleStatusDoc, PromotionDoc,
    ValidationIssueDoc,
};
use crate::api::system::dependencies::PromoteReportDoc;
use crate::api::definition::write_guard::{require_lease, require_write_guard};
use crate::envelope::{error_response, ok};
use crate::extract::IdPath;
use crate::router::ApiState;

/// The kind of definition these routes carry.
const KIND: wf_api::definition::draft::DefinitionKind =
    wf_api::definition::draft::DefinitionKind::Node;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route(
            "/templates/node/drafts",
            get(handle_list_drafts).post(handle_save_draft),
        )
        .route(
            "/templates/node/drafts/{id}",
            get(handle_get_draft).delete(handle_delete_draft),
        )
        .route(
            "/templates/node/drafts/{id}/promote",
            post(handle_promote_draft),
        )
        .route(
            "/templates/node/drafts/{id}/validate",
            get(handle_validate_draft),
        )
        .route("/templates/node/validate", post(handle_validate_body))
        .route("/templates/node/{id}/lifecycle", get(handle_lifecycle))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DraftListQuery {
    /// Narrow the list to the drafts of one definition.
    definition_id: Option<String>,
    /// Maximum number of drafts to return (validation runs on this page).
    limit: Option<usize>,
    /// Number of drafts to skip before applying `limit`.
    offset: Option<usize>,
}

#[utoipa::path(
    get,
    path = "/api/v1/templates/node/drafts",
    operation_id = "get_templates_node_drafts",
    tag = "template",
    params(DraftListQuery),
    responses((status = 200, description = "Draft summaries with aggregated validation", body = crate::envelope::ApiEnvelope<Vec<DraftSummaryDoc>>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_drafts(
    State(state): State<ApiState>,
    Query(query): Query<DraftListQuery>,
) -> impl IntoResponse {
    let summaries = wf_api::list_draft_summaries(
        &state.ctx,
        KIND,
        query.definition_id.as_deref(),
        query.limit,
        query.offset,
    )
    .await;
    match summaries {
        Ok(summaries) => ok(summaries
            .into_iter()
            .map(DraftSummaryDoc::from)
            .collect::<Vec<_>>())
        .into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/templates/node/drafts",
    operation_id = "post_templates_node_drafts",
    tag = "template",
    request_body = serde_json::Value,
    responses((status = 200, description = "Node template draft created", body = crate::envelope::ApiEnvelope<String>), (status = 400, description = "Invalid request body", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_save_draft(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(template): Json<wf_api::NodeTemplateStorageMetadata>,
) -> impl IntoResponse {
    if let Err(response) = require_lease(&state, &headers, "node", &template.id) {
        return response;
    }
    match wf_api::template::node_draft::save_draft(&state.ctx, &template).await {
        Ok(()) => ok(template.id.to_string()).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/templates/node/drafts/{id}",
    operation_id = "get_templates_node_drafts_id",
    tag = "template",
    params(IdPath),
    responses((status = 200, description = "Draft detail with validation", body = crate::envelope::ApiEnvelope<DraftDetailDoc>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_draft(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::template::node_draft::get_draft(&state.ctx, &path.id).await {
        Ok(draft) => {
            let validation = async { wf_api::definition::draft::validate_node_draft_outcome(&draft) }.await;
            ok(DraftDetailDoc::new(
                draft.id.to_string(),
                draft.name.clone(),
                draft.updated_at,
                validation,
                &draft,
            ))
            .into_response()
        }
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/templates/node/drafts/{id}",
    operation_id = "delete_templates_node_drafts_id",
    tag = "template",
    params(IdPath),
    responses((status = 200, description = "Node template draft deleted", body = crate::envelope::ApiEnvelope<bool>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_draft(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(response) = require_lease(&state, &headers, "node", &path.id) {
        return response;
    }
    match wf_api::definition::draft::delete_draft(&state.ctx, KIND, &path.id).await {
        Ok(deleted) => ok(deleted).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/templates/node/drafts/{id}/promote",
    operation_id = "post_templates_node_drafts_id_promote",
    tag = "template",
    params(IdPath),
    responses((status = 200, description = "Draft promoted", body = crate::envelope::ApiEnvelope<PromotionDoc>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_promote_draft(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "node", &path.id).await {
        return response;
    }
    match wf_api::definition::draft::promote_draft(&state.ctx, KIND, &path.id).await {
        Ok(outcome) => ok(PromotionDoc {
            warnings: outcome
                .warnings
                .into_iter()
                .map(ValidationIssueDoc::from)
                .collect(),
            impact: PromoteReportDoc::from(outcome.impact),
        })
        .into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/templates/node/drafts/{id}/validate",
    operation_id = "get_templates_node_drafts_id_validate",
    tag = "template",
    params(IdPath),
    responses((status = 200, description = "Structured draft validation result (invalid drafts still return 200)", body = crate::envelope::ApiEnvelope<DraftValidationDoc>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_validate_draft(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::definition::draft::validate_draft_outcome(&state.ctx, KIND, &path.id).await {
        Ok(validation) => ok(DraftValidationDoc::from(validation)).into_response(),
        Err(e) => error_response(e),
    }
}

/// Dry-run compile gate over an unsaved node template body: read-only,
/// never persists.
#[utoipa::path(
    post,
    path = "/api/v1/templates/node/validate",
    operation_id = "post_templates_node_validate",
    tag = "template",
    request_body = serde_json::Value,
    responses((status = 200, description = "Dry-run validation issues (empty when valid)", body = crate::envelope::ApiEnvelope<Vec<ValidationIssueDoc>>), (status = 400, description = "Invalid request body", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_validate_body(
    State(_state): State<ApiState>,
    Json(template): Json<wf_api::NodeTemplateStorageMetadata>,
) -> impl IntoResponse {
    let result = wf_api::template::node_template::validate_node_template_dry_run(&template);
    ok(result
        .errors
        .into_iter()
        .map(ValidationIssueDoc::from)
        .collect::<Vec<_>>())
    .into_response()
}

#[utoipa::path(
    get,
    path = "/api/v1/templates/node/{id}/lifecycle",
    operation_id = "get_templates_node_id_lifecycle",
    tag = "template",
    params(IdPath),
    responses((status = 200, description = "Definition lifecycle", body = crate::envelope::ApiEnvelope<Option<LifecycleStatusDoc>>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_lifecycle(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    let status = wf_api::definition::draft::lifecycle_of(&state.ctx, KIND, &path.id)
        .await
        .map(LifecycleStatusDoc::from);
    ok(status).into_response()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::Body as AxBody;
    use axum::http::{Request, StatusCode};
    use axum::response::Response;
    use tower::ServiceExt;
    use wf_api::ApiContext;

    fn app() -> axum::Router {
        let ctx = Arc::new(ApiContext::new(
            wf_storage::context::StorageContext::new_memory(),
            Arc::new(wf_resource::registry::ResourceRegistries::new()),
        ));
        crate::router::api_router(ctx)
    }

    async fn post(body: serde_json::Value) -> Response {
        app()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/templates/node/validate")
                    .header("content-type", "application/json")
                    .body(AxBody::from(body.to_string()))
                    .expect("request"),
            )
            .await
            .expect("router response")
    }

    async fn json_body(response: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body");
        serde_json::from_slice(&bytes).expect("json response")
    }

    #[tokio::test]
    async fn node_template_validation_dry_run_reports_issues() {
        let invalid = post(serde_json::json!({
            "id": "nt-invalid",
            "name": "",
            "node_type": "SCRIPT",
            "created_at": 1000,
            "updated_at": 1000
        }))
        .await;
        assert_eq!(invalid.status(), StatusCode::OK);
        let body = json_body(invalid).await;
        assert_eq!(body["success"], true);
        let issues = body["data"].as_array().expect("validation issues");
        assert!(!issues.is_empty());
        assert_eq!(issues[0]["field"], "template");

        let valid = post(serde_json::json!({
            "id": "nt-valid",
            "name": "Valid",
            "node_type": "SCRIPT",
            "created_at": 1000,
            "updated_at": 1000
        }))
        .await;
        assert_eq!(valid.status(), StatusCode::OK);
        let body = json_body(valid).await;
        assert_eq!(body["success"], true);
        assert!(body["data"].as_array().expect("issues").is_empty());

        let malformed = post(serde_json::json!({"id": "nt-incomplete"})).await;
        assert_eq!(malformed.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
}
