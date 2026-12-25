//! Approval and user interaction surface: blocking tool-approval flows and
//! the persisted interaction records they produce.
//!
//! `/approvals/check` and `/approvals/execute-tool` evaluate the approval
//! policy first (mirroring the engine gates): auto-approved and denied calls
//! resolve without a handler, and only an `Ask` decision waits on a human
//! responder. `/approvals/request` always needs a human. When an `Ask` (or
//! explicit request) finds no `UserInteractionHandler` registered there is
//! nobody to answer, so the endpoints fail fast instead of blocking forever.

use axum::extract::{Path, Query, State};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

use wf_api::ToolApprovalRequestData;
use wf_api::ToolExecutionOptions;
use wf_api::UserInteractionListOptions;
use wf_api::UserInteractionStorageMetadata;

use crate::envelope::{err, error_response, ok, InvalidParams};
use crate::extract::{ExecutionIdPath, IdPath, ListQuery};
use crate::paged::{fetch_size, ok_page, resolve_page, resolve_page_fields};
use crate::router::ApiState;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/approvals/request", post(handle_request_approval))
        .route("/approvals/check", post(handle_check_approval))
        .route("/approvals/execute-tool", post(handle_execute_tool))
        .route(
            "/interactions",
            get(handle_list_interactions).post(handle_save_interaction),
        )
        .route(
            "/interactions/by-execution/{executionId}",
            get(handle_interactions_by_execution),
        )
        .route(
            "/interactions/by-status/{status}",
            get(handle_interactions_by_status),
        )
        .route(
            "/interactions/{id}",
            get(handle_get_interaction).delete(handle_delete_interaction),
        )
        .route(
            "/interactions/{id}/respond",
            post(handle_respond_interaction),
        )
        .route("/interactions/stats", get(handle_interaction_stats))
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ApprovalRequestBody {
    execution_id: String,
    #[schema(value_type = Object)]
    request: ToolApprovalRequestData,
}

#[utoipa::path(
    post,
    path = "/api/v1/approvals/request",
    tag = "workflow",
    request_body = ApprovalRequestBody,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_request_approval(
    State(state): State<ApiState>,
    Json(body): Json<ApprovalRequestBody>,
) -> impl IntoResponse {
    if !wf_api::entity::user_interaction::has_handler(&state.ctx).await {
        return err(InvalidParams::validation(
            "no user interaction handler is registered; cannot wait for approval",
        ))
        .into_response();
    }
    match wf_api::workflow::approval::request_user_approval(
        &state.ctx,
        &body.execution_id,
        &body.request,
    )
    .await
    {
        Ok((interaction_id, response)) => ok((interaction_id, response)).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ApprovalCheckBody {
    execution_id: String,
    #[schema(value_type = Object)]
    request: ToolApprovalRequestData,
}

#[utoipa::path(
    post,
    path = "/api/v1/approvals/check",
    tag = "workflow",
    request_body = ApprovalCheckBody,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_check_approval(
    State(state): State<ApiState>,
    Json(body): Json<ApprovalCheckBody>,
) -> impl IntoResponse {
    // Policy-first, mirroring the engine gates: auto-approved and denied
    // calls resolve without a handler; only an `Ask` decision needs a human
    // and fails fast when nobody can answer.
    let options = wf_api::workflow::tool_approval_handler::host_approval_options(&state.ctx);
    let tool_snapshot = state
        .ctx
        .tool_registry
        .list_tools()
        .into_iter()
        .find(|t| t.name == body.request.tool_name);
    let mcp_manager = state.ctx.tool_registry.mcp_manager();
    let mcp_registry = mcp_manager.as_ref().map(|m| m.registry().as_ref());
    let mcp_context = wf_api::McpToolContext {
        tool: tool_snapshot.as_ref(),
        mcp_registry,
    };
    let decision = wf_api::ToolApprovalCoordinator::new(options.clone())
        .evaluate_with_mcp_context(
            std::slice::from_ref(&body.request),
            std::slice::from_ref(&mcp_context),
        )
        .remove(0);
    if matches!(decision, wf_api::ApprovalDecision::Ask)
        && !wf_api::entity::user_interaction::has_handler(&state.ctx).await
    {
        return err(InvalidParams::validation(
            "no user interaction handler is registered; cannot wait for approval",
        ))
        .into_response();
    }
    match wf_api::workflow::approval::check_and_request_approval(
        &state.ctx,
        &body.execution_id,
        &body.request,
        Some(options),
    )
    .await
    {
        Ok(result) => ok(result).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ExecuteToolBody {
    execution_id: String,
    tool_id: String,
    parameters: Value,
    #[schema(value_type = Object)]
    options: Option<ToolExecutionOptions>,
}

#[utoipa::path(
    post,
    path = "/api/v1/approvals/execute-tool",
    operation_id = "post_approvals_execute_tool",
    tag = "workflow",
    request_body = ExecuteToolBody,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_execute_tool(
    State(state): State<ApiState>,
    Json(body): Json<ExecuteToolBody>,
) -> impl IntoResponse {
    // Policy-first like `handle_check_approval`: resolve the tool's risk
    // from the registry and evaluate before requiring a handler, so
    // auto-approved and denied tools behave the same with or without one.
    let tool_snapshot = state.ctx.tool_registry.get_tool(&body.tool_id);
    let risk_level = tool_snapshot
        .as_ref()
        .and_then(|tool| tool.metadata.as_ref())
        .and_then(|m| m.risk_level)
        .map(|level| level.as_str().to_string());
    let policy_request = ToolApprovalRequestData {
        tool_call_id: wf_api::generate_id(),
        tool_name: body.tool_id.clone(),
        tool_description: None,
        parameters: body.parameters.clone(),
        risk_level,
        resolved_domains: None,
        pending_queue: None,
        batch_id: None,
        tool_index: None,
        total_tools: None,
        execution_id: None,
        taint_sources: Vec::new(),
    };
    let policy_options = wf_api::workflow::tool_approval_handler::host_approval_options(&state.ctx);
    let mcp_manager = state.ctx.tool_registry.mcp_manager();
    let mcp_registry = mcp_manager.as_ref().map(|m| m.registry().as_ref());
    let mcp_context = wf_api::McpToolContext {
        tool: tool_snapshot.as_ref(),
        mcp_registry,
    };
    let decision = wf_api::ToolApprovalCoordinator::new(policy_options.clone())
        .evaluate_with_mcp_context(
            std::slice::from_ref(&policy_request),
            std::slice::from_ref(&mcp_context),
        )
        .remove(0);
    if matches!(decision, wf_api::ApprovalDecision::Ask)
        && !wf_api::entity::user_interaction::has_handler(&state.ctx).await
    {
        return err(InvalidParams::validation(
            "no user interaction handler is registered; cannot wait for approval",
        ))
        .into_response();
    }
    match wf_api::workflow::approval::execute_tool_with_approval(
        &state.ctx,
        &body.execution_id,
        &body.tool_id,
        &body.parameters,
        body.options,
        Some(policy_options),
    )
    .await
    {
        Ok(result) => ok(result).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ListInteractionsQuery {
    /// Page limit
    limit: Option<u64>,
    /// Page offset
    offset: Option<u64>,
    execution_id: Option<String>,
    status: Option<String>,
    interaction_type: Option<String>,
}

#[utoipa::path(
    get,
    path = "/api/v1/interactions",
    operation_id = "get_interactions",
    tag = "workflow",
    params(ListInteractionsQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<crate::paged::PageView<serde_json::Value>>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_interactions(
    State(state): State<ApiState>,
    Query(query): Query<ListInteractionsQuery>,
) -> impl IntoResponse {
    let (limit, offset) = resolve_page_fields(query.limit, query.offset);
    let options = UserInteractionListOptions {
        offset: Some(offset),
        limit: Some(fetch_size(limit)),
        execution_id_filter: query.execution_id,
        status_filter: query.status,
        interaction_type_filter: query.interaction_type,
    };
    match wf_api::entity::user_interaction::list_interactions(&state.ctx.storage, Some(options))
        .await
    {
        Ok(interactions) => ok_page(interactions, limit, offset).into_response(),
        Err(e) => error_response(e),
    }
}

/// Persist an interaction record directly (approval flows create records
/// implicitly; this endpoint supports manual bookkeeping).
#[utoipa::path(
    post,
    path = "/api/v1/interactions",
    tag = "workflow",
    request_body = serde_json::Value,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_save_interaction(
    State(state): State<ApiState>,
    Json(interaction): Json<UserInteractionStorageMetadata>,
) -> impl IntoResponse {
    match wf_api::entity::user_interaction::save_interaction(&state.ctx.storage, &interaction).await
    {
        Ok(()) => ok(interaction.id.to_string()).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/interactions/{id}",
    operation_id = "get_interactions_id",
    tag = "workflow",
    params(IdPath),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_interaction(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::entity::user_interaction::get_interaction(&state.ctx.storage, &path.id).await {
        Ok(interaction) => ok(interaction).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/interactions/{id}",
    tag = "workflow",
    params(IdPath),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_interaction(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::entity::user_interaction::delete_interaction(&state.ctx.storage, &path.id).await {
        Ok(deleted) => ok(deleted).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/interactions/by-execution/{executionId}",
    tag = "workflow",
    params(ExecutionIdPath, ListQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<crate::paged::PageView<serde_json::Value>>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_interactions_by_execution(
    State(state): State<ApiState>,
    Path(path): Path<ExecutionIdPath>,
    Query(query): Query<ListQuery>,
) -> impl IntoResponse {
    match wf_api::entity::user_interaction::list_interactions_by_execution(
        &state.ctx.storage,
        &path.execution_id,
    )
    .await
    {
        Ok(interactions) => {
            let (limit, offset) = resolve_page(&query);
            let window = interactions
                .into_iter()
                .skip(offset as usize)
                .take(fetch_size(limit) as usize)
                .collect();
            ok_page(window, limit, offset).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
pub(crate) struct StatusPath {
    status: String,
}

#[utoipa::path(
    get,
    path = "/api/v1/interactions/by-status/{status}",
    tag = "workflow",
    params(StatusPath, ListQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<crate::paged::PageView<serde_json::Value>>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_interactions_by_status(
    State(state): State<ApiState>,
    Path(path): Path<StatusPath>,
    Query(query): Query<ListQuery>,
) -> impl IntoResponse {
    match wf_api::entity::user_interaction::list_interactions_by_status(
        &state.ctx.storage,
        &path.status,
    )
    .await
    {
        Ok(interactions) => {
            let (limit, offset) = resolve_page(&query);
            let window = interactions
                .into_iter()
                .skip(offset as usize)
                .take(fetch_size(limit) as usize)
                .collect();
            ok_page(window, limit, offset).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct RespondBody {
    response_data: Option<Value>,
    result_data: Option<Value>,
}

#[utoipa::path(
    post,
    path = "/api/v1/interactions/{id}/respond",
    operation_id = "post_interactions_id_respond",
    tag = "workflow",
    params(IdPath),
    request_body = RespondBody,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_respond_interaction(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    Json(body): Json<RespondBody>,
) -> impl IntoResponse {
    let interaction =
        match wf_api::entity::user_interaction::get_interaction(&state.ctx.storage, &path.id).await
        {
            Ok(interaction) => interaction,
            Err(e) => return error_response(e),
        };
    match wf_api::entity::user_interaction::respond_interaction(
        &state.ctx.storage,
        &path.id,
        body.response_data,
        body.result_data,
    )
    .await
    {
        Ok(()) => {
            wf_api::workflow::approval::publish_tool_approval_responded(
                &state.ctx.event_bus,
                &interaction,
            );
            ok(()).into_response()
        }
        Err(e) => {
            wf_api::workflow::approval::publish_tool_approval_failed(
                &state.ctx.event_bus,
                &interaction.execution_id,
                &path.id,
                &e.to_string(),
            );
            error_response(e)
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/interactions/stats",
    tag = "workflow",
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_interaction_stats(State(state): State<ApiState>) -> impl IntoResponse {
    match wf_api::entity::user_interaction::get_interaction_stats(&state.ctx.storage).await {
        Ok(stats) => ok(stats).into_response(),
        Err(e) => error_response(e),
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body as AxBody;
    use axum::http::{Request, StatusCode};
    use axum::response::Response;
    use std::sync::Arc;
    use tower::ServiceExt;
    use wf_api::ApiContext;

    fn make_ctx() -> Arc<ApiContext> {
        Arc::new(ApiContext::new(
            wf_storage::context::StorageContext::new_memory(),
            Arc::new(wf_resource::registry::ResourceRegistries::new()),
        ))
    }

    async fn send(ctx: Arc<ApiContext>, method: &str, uri: &str) -> Response {
        crate::router::api_router(ctx)
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(AxBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn json_body(response: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn approval_fails_fast_without_handler() {
        let ctx = make_ctx();
        let response = crate::router::api_router(ctx)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/approvals/request")
                    .header("content-type", "application/json")
                    .body(AxBody::from(
                        serde_json::to_vec(&serde_json::json!({
                            "execution_id": "exec-1",
                            "request": {
                                "tool_call_id": "call-1",
                                "tool_name": "bash",
                                "parameters": {"command": "ls"}
                            }
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn interactions_are_queryable() {
        let ctx = make_ctx();
        for uri in [
            "/api/v1/interactions",
            "/api/v1/interactions/stats",
            "/api/v1/interactions/by-execution/exec-1",
            "/api/v1/interactions/by-status/pending",
        ] {
            let response = send(ctx.clone(), "GET", uri).await;
            assert_eq!(response.status(), StatusCode::OK, "uri: {uri}");
        }

        let missing = send(ctx.clone(), "GET", "/api/v1/interactions/nope").await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        let body = json_body(missing).await;
        assert_eq!(body["success"], false);

        let deleted = crate::router::api_router(ctx)
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/v1/interactions/nope")
                    .body(AxBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(deleted.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn interaction_can_be_saved_directly() {
        let ctx = make_ctx();
        let interaction = serde_json::json!({
            "id": "inter-1",
            "execution_id": "exec-1",
            "interaction_type": "manual",
            "status": "pending",
            "request_data": {"question": "proceed?"},
            "created_at": 1000
        });
        let saved = crate::router::api_router(ctx.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/interactions")
                    .header("content-type", "application/json")
                    .body(AxBody::from(interaction.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(saved.status(), StatusCode::OK, "save interaction");

        let fetched = send(ctx.clone(), "GET", "/api/v1/interactions/inter-1").await;
        assert_eq!(
            fetched.status(),
            StatusCode::OK,
            "fetched saved interaction"
        );
    }
}
