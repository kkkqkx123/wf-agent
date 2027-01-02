//! Workflow draft lifecycle: editable drafts that never execute directly,
//! publish preview validation, promotion to formal definitions and the
//! Draft/Formal/Expired lifecycle view. Thin transport adapters over the
//! shared draft service at `wf-api::definition::draft`.

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use utoipa::IntoParams;

use crate::api::definition::drafts::{
    DraftDetailDoc, DraftSummaryDoc, DraftValidationDoc, LifecycleStatusDoc, PromoteAllItemDoc,
    PromotionDoc, ValidationIssueDoc,
};
use crate::api::definition::write_guard::{require_lease, require_write_guard};
use crate::envelope::{error_response, ok};
use crate::extract::IdPath;
use crate::router::ApiState;

/// The kind of definition these routes carry.
const KIND: wf_api::definition::draft::DefinitionKind =
    wf_api::definition::draft::DefinitionKind::Workflow;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route(
            "/workflows/drafts",
            get(handle_list_drafts).post(handle_save_draft),
        )
        .route("/workflows/drafts/promote-all", post(handle_promote_all))
        .route(
            "/workflows/drafts/{id}",
            get(handle_get_draft).delete(handle_delete_draft),
        )
        .route("/workflows/drafts/{id}/promote", post(handle_promote_draft))
        .route(
            "/workflows/drafts/{id}/validate",
            get(handle_validate_draft),
        )
        .route("/workflows/{id}/lifecycle", get(handle_lifecycle))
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
    path = "/api/v1/workflows/drafts",
    operation_id = "get_workflows_drafts",
    tag = "workflow",
    params(DraftListQuery),
    responses((status = 200, description = "Draft list: array of full workflow definitions (free-form; drafts may be incomplete and never execute directly)", body = crate::envelope::ApiEnvelope<Vec<DraftSummaryDoc>>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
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
    path = "/api/v1/workflows/drafts",
    operation_id = "post_workflows_drafts",
    tag = "workflow",
    request_body = serde_json::Value,
    responses((status = 200, description = "Workflow draft id", body = crate::envelope::ApiEnvelope<String>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_save_draft(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(workflow): Json<wf_api::WorkflowDefinition>,
) -> impl IntoResponse {
    let owner = match wf_api::workflow::draft::draft_owner_id(&state.ctx, &workflow.id).await {
        Ok(owner) => owner,
        Err(e) => return error_response(e),
    };
    if let Err(response) = require_lease(&state, &headers, "workflow", &owner) {
        return response;
    }
    match wf_api::workflow::draft::save_draft(&state.ctx, &workflow).await {
        Ok(()) => ok(workflow.id.to_string()).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/workflows/drafts/{id}",
    operation_id = "get_workflows_drafts_id",
    tag = "workflow",
    params(IdPath),
    responses((status = 200, description = "Draft detail with validation", body = crate::envelope::ApiEnvelope<DraftDetailDoc>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_draft(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::workflow::draft::get_draft(&state.ctx, &path.id).await {
        Ok(draft) => {
            let validation = wf_api::definition::draft::validate_workflow_draft_outcome(&state.ctx, &draft).await;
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
    path = "/api/v1/workflows/drafts/{id}",
    operation_id = "delete_workflows_drafts_id",
    tag = "workflow",
    params(IdPath),
    responses((status = 200, description = "Draft deleted", body = crate::envelope::ApiEnvelope<bool>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_draft(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let owner = match wf_api::workflow::draft::draft_owner_id(&state.ctx, &path.id).await {
        Ok(owner) => owner,
        Err(e) => return error_response(e),
    };
    if let Err(response) = require_lease(&state, &headers, "workflow", &owner) {
        return response;
    }
    match wf_api::definition::draft::delete_draft(&state.ctx, KIND, &path.id).await {
        Ok(deleted) => ok(deleted).into_response(),
        Err(e) => error_response(e),
    }
}

pub(crate) use crate::api::system::dependencies::PromoteReportDoc;

#[utoipa::path(
    post,
    path = "/api/v1/workflows/drafts/{id}/promote",
    operation_id = "post_workflows_drafts_id_promote",
    tag = "workflow",
    params(IdPath),
    responses((status = 200, description = "Promotion report", body = crate::envelope::ApiEnvelope<PromotionDoc>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_promote_draft(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let owner = match wf_api::workflow::draft::draft_owner_id(&state.ctx, &path.id).await {
        Ok(owner) => owner,
        Err(e) => return error_response(e),
    };
    if let Err(response) = require_write_guard(&state, &headers, "workflow", &owner).await {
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
    post,
    path = "/api/v1/workflows/drafts/promote-all",
    tag = "workflow",
    responses((status = 200, description = "Per-draft promotion outcomes", body = crate::envelope::ApiEnvelope<Vec<PromoteAllItemDoc>>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_promote_all(State(state): State<ApiState>) -> impl IntoResponse {
    let outcomes = wf_api::workflow::draft::promote_all_drafts(&state.ctx).await;
    let views: Vec<PromoteAllItemDoc> = outcomes
        .into_iter()
        .map(|(id, result)| match result {
            Ok(report) => PromoteAllItemDoc {
                id,
                ok: true,
                report: Some(PromoteReportDoc::from(report)),
                error: None,
            },
            Err(e) => PromoteAllItemDoc {
                id,
                ok: false,
                report: None,
                error: Some(e.to_string()),
            },
        })
        .collect();
    ok(views).into_response()
}

#[utoipa::path(
    get,
    path = "/api/v1/workflows/drafts/{id}/validate",
    operation_id = "get_workflows_drafts_id_validate",
    tag = "workflow",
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

#[utoipa::path(
    get,
    path = "/api/v1/workflows/{id}/lifecycle",
    operation_id = "get_workflows_id_lifecycle",
    tag = "workflow",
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
    use axum::body::Body as AxBody;
    use axum::http::{Request, StatusCode};
    use std::sync::Arc;
    use tower::ServiceExt;
    use wf_api::ApiContext;

    fn make_ctx() -> Arc<ApiContext> {
        Arc::new(ApiContext::new(
            wf_storage::context::StorageContext::new_memory(),
            Arc::new(wf_resource::registry::ResourceRegistries::new()),
        ))
    }

    fn formal_workflow(id: &str) -> wf_api::WorkflowDefinition {
        wf_api::WorkflowDefinition {
            revision: 0,
            id: id.into(),
            name: format!("Workflow {id}"),
            description: None,
            r#type: None,
            version: None,
            nodes: vec![
                wf_api::BaseStaticNode {
                    references: Vec::new(),
                    id: "start".into(),
                    node_type: wf_types::node::StaticNodeType::Start,
                    name: Some("start".into()),
                    description: None,
                    config: None,
                    execution_config: None,
                },
                wf_api::BaseStaticNode {
                    references: Vec::new(),
                    id: "end".into(),
                    node_type: wf_types::node::StaticNodeType::End,
                    name: Some("end".into()),
                    description: None,
                    config: None,
                    execution_config: None,
                },
            ],
            edges: vec![wf_api::Edge {
                id: "e1".into(),
                source_node_id: "start".into(),
                target_node_id: "end".into(),
                r#type: wf_types::workflow::EdgeType::Default,
                condition: None,
                label: None,
                description: None,
                weight: None,
                metadata: None,
                error_route: None,
            }],
            config: None,
            variables: None,
            input_strict: None,
            triggered_subworkflow_config: None,
            metadata: None,
            created_at: wf_api::now(),
            updated_at: wf_api::now(),
            available_tools: None,
            hooks: None,
            layout: None,
        }
    }

    async fn send(
        ctx: Arc<ApiContext>,
        method: &str,
        uri: &str,
        body: Option<String>,
    ) -> StatusCode {
        let builder = Request::builder().method(method).uri(uri);
        let request = if let Some(body) = body {
            builder
                .header("content-type", "application/json")
                .body(AxBody::from(body))
                .unwrap()
        } else {
            builder.body(AxBody::empty()).unwrap()
        };
        crate::router::api_router(ctx)
            .oneshot(request)
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn draft_lifecycle_round_trip() {
        let ctx = make_ctx();
        let body = serde_json::to_string(&formal_workflow("wf-draft")).unwrap();
        assert_eq!(
            send(ctx.clone(), "POST", "/api/v1/workflows/drafts", Some(body)).await,
            StatusCode::OK
        );
        assert_eq!(
            send(ctx.clone(), "GET", "/api/v1/workflows/drafts", None).await,
            StatusCode::OK
        );
        assert_eq!(
            send(
                ctx.clone(),
                "GET",
                "/api/v1/workflows/wf-draft/lifecycle",
                None
            )
            .await,
            StatusCode::OK
        );
        assert_eq!(
            send(
                ctx.clone(),
                "POST",
                "/api/v1/workflows/drafts/wf-draft/promote",
                None
            )
            .await,
            StatusCode::OK
        );
        assert_eq!(
            send(ctx, "GET", "/api/v1/workflows/wf-draft", None).await,
            StatusCode::OK
        );
    }
}
