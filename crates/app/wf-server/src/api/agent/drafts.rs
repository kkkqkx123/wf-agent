//! Agent draft lifecycle: editable agent definitions that promote into the
//! formal agent template registry. Thin transport adapters over the shared
//! draft service at `wf-api::definition::draft`.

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
    wf_api::definition::draft::DefinitionKind::Agent;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route(
            "/agents/drafts",
            get(handle_list_drafts).post(handle_save_draft),
        )
        .route(
            "/agents/drafts/{id}",
            get(handle_get_draft).delete(handle_delete_draft),
        )
        .route("/agents/drafts/{id}/promote", post(handle_promote_draft))
        .route("/agents/drafts/{id}/validate", get(handle_validate_draft))
        .route("/agents/{id}/lifecycle", get(handle_lifecycle))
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
    path = "/api/v1/agents/drafts",
    operation_id = "get_agents_drafts",
    tag = "agent",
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
    path = "/api/v1/agents/drafts",
    operation_id = "post_agents_drafts",
    tag = "agent",
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Agent draft created", body = crate::envelope::ApiEnvelope<String>),
        (status = 400, description = "Invalid request body", body = crate::envelope::ErrorResponse),
        (status = 409, description = "Agent draft already exists", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_save_draft(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(definition): Json<wf_api::AgentDefinition>,
) -> impl IntoResponse {
    if let Err(response) = require_lease(&state, &headers, "agent", &definition.id) {
        return response;
    }
    match wf_api::agent::agent_draft::save_draft(&state.ctx, &definition).await {
        Ok(()) => ok(definition.id.to_string()).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/agents/drafts/{id}",
    operation_id = "get_agents_drafts_id",
    tag = "agent",
    params(IdPath),
    responses((status = 200, description = "Draft detail with validation", body = crate::envelope::ApiEnvelope<DraftDetailDoc>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_draft(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::agent::agent_draft::get_draft(&state.ctx, &path.id).await {
        Ok(draft) => {
            let validation = wf_api::definition::draft::validate_agent_draft_outcome(&state.ctx, &draft).await;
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
    path = "/api/v1/agents/drafts/{id}",
    operation_id = "delete_agents_drafts_id",
    tag = "agent",
    params(IdPath),
    responses(
        (status = 200, description = "Agent draft deleted", body = crate::envelope::ApiEnvelope<bool>),
        (status = 404, description = "Not found", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_draft(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(response) = require_lease(&state, &headers, "agent", &path.id) {
        return response;
    }
    match wf_api::definition::draft::delete_draft(&state.ctx, KIND, &path.id).await {
        Ok(deleted) => ok(deleted).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/agents/drafts/{id}/promote",
    operation_id = "post_agents_drafts_id_promote",
    tag = "agent",
    params(IdPath),
    responses(
        (status = 200, description = "Draft promoted", body = crate::envelope::ApiEnvelope<PromotionDoc>),
        (status = 404, description = "Not found", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_promote_draft(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "agent", &path.id).await {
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
    path = "/api/v1/agents/drafts/{id}/validate",
    operation_id = "get_agents_drafts_id_validate",
    tag = "agent",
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
    path = "/api/v1/agents/{id}/lifecycle",
    operation_id = "get_agents_id_lifecycle",
    tag = "agent",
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

    fn draft_agent(id: &str) -> wf_api::AgentDefinition {
        wf_api::AgentDefinition {
            revision: 0,
            id: id.into(),
            name: format!("Draft {id}"),
            description: None,
            version: None,
            config: None,
            metadata: None,
            created_at: wf_api::now(),
            updated_at: wf_api::now(),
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
    async fn agent_draft_lifecycle_round_trip() {
        let ctx = make_ctx();
        let body = serde_json::to_string(&draft_agent("agent-draft")).unwrap();
        assert_eq!(
            send(ctx.clone(), "POST", "/api/v1/agents/drafts", Some(body)).await,
            StatusCode::OK
        );
        assert_eq!(
            send(ctx.clone(), "GET", "/api/v1/agents/draft-missing", None).await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            send(
                ctx.clone(),
                "POST",
                "/api/v1/agents/drafts/agent-draft/promote",
                None
            )
            .await,
            StatusCode::OK
        );
    }
}
