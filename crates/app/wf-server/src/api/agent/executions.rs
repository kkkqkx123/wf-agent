//! Agent execution surface: agent execution records and agent-loop
//! checkpoints. Handlers are thin transport adapters over the
//! `wf-api::agent` execution and checkpoint surfaces.

use axum::extract::{Extension, Path, Query, State};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

use crate::directory::scope_dir_string as scope_dir;
use crate::envelope::{error_response, ok};
use crate::extract::{DefIdPath, IdPath, ListQuery};
use crate::paged::{
    fetch_size, ok_capped, ok_page, resolve_page, resolve_page_fields, MAX_CHAIN_ENTRIES,
};
use crate::router::ApiState;
pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        // ── agent executions ──
        .route("/agent-executions", get(handle_agent_executions))
        .route(
            "/agent-executions/count",
            get(handle_agent_executions_count),
        )
        .route(
            "/agent-executions/{id}",
            get(handle_get_agent_execution).delete(handle_delete_agent_execution),
        )
        .route(
            "/agent-executions/by-definition/{defId}",
            get(handle_executions_by_definition),
        )
        .route("/agent-executions/stats", get(handle_execution_statistics))
        .route(
            "/agent-executions/by-status/{status}",
            get(handle_executions_by_status),
        )
        // ── agent checkpoints ──
        .route(
            "/agent-loops/{id}/checkpoints",
            get(handle_list_checkpoints).post(handle_create_checkpoint),
        )
        .route(
            "/agent-loops/{id}/checkpoints/{cid}/restore",
            post(handle_restore_checkpoint),
        )
        .route(
            "/agent-loops/{id}/checkpoints/{cid}/resume",
            post(handle_resume_checkpoint),
        )
        .route(
            "/agent-loops/{id}/checkpoints/chain",
            get(handle_checkpoint_chain),
        )
        .route(
            "/agent-loops/{id}/checkpoints",
            delete(handle_delete_checkpoints),
        )
        .route(
            "/agent-loops/{id}/checkpoints/{cid}",
            delete(handle_delete_checkpoint),
        )
        .route(
            "/agent-checkpoints/stats",
            get(handle_checkpoint_statistics),
        )
}

// ── agent executions ──────────────────────────────────────────────

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct AgentExecutionsQuery {
    /// Page limit
    limit: Option<u64>,
    /// Page offset
    offset: Option<u64>,
    status: Option<String>,
    agent_id: Option<String>,
    /// Filter by executor (`agent` or `chat`)
    execution_type: Option<String>,
    /// Inclusive lower bound on `startedAt` (ms epoch).
    started_from: Option<i64>,
    /// Inclusive upper bound on `startedAt` (ms epoch).
    started_to: Option<i64>,
    /// Sort by start time: `asc` or `desc` (default `desc`).
    order: Option<String>,
}

/// Filter for the agent execution count endpoint.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct AgentExecutionsCountQuery {
    status: Option<String>,
    agent_id: Option<String>,
    /// Filter by executor (`agent` or `chat`)
    execution_type: Option<String>,
    started_from: Option<i64>,
    started_to: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct AgentExecutionCountView {
    pub(crate) count: usize,
}

fn parse_order(order: Option<&str>) -> Result<bool, String> {
    match order {
        None => Ok(true),
        Some(raw) if raw.eq_ignore_ascii_case("desc") => Ok(true),
        Some(raw) if raw.eq_ignore_ascii_case("asc") => Ok(false),
        Some(raw) => Err(format!("unknown order: {raw} (expected asc or desc)")),
    }
}

fn parse_status_opt(status: Option<&str>) -> Result<Option<wf_types::ExecutionStatus>, String> {
    match status {
        None => Ok(None),
        Some(raw) => raw
            .parse::<wf_types::ExecutionStatus>()
            .map(Some)
            .map_err(|_| format!("unknown status: {raw}")),
    }
}

fn parse_execution_type_opt(
    execution_type: Option<&str>,
) -> Result<Option<wf_types::execution::ExecutionType>, String> {
    match execution_type {
        None => Ok(None),
        Some(raw) => wf_types::execution::ExecutionType::parse(raw)
            .map(Some)
            .ok_or_else(|| format!("unknown execution_type: {raw}")),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/agent-executions",
    tag = "agent",
    params(AgentExecutionsQuery),
    responses(
        (status = 200, description = "List of agent executions", body = crate::envelope::ApiEnvelope<crate::paged::PageView<serde_json::Value>>),
        (status = 400, description = "Invalid query parameters", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_agent_executions(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Query(query): Query<AgentExecutionsQuery>,
) -> impl IntoResponse {
    let order_desc = match parse_order(query.order.as_deref()) {
        Ok(order) => order,
        Err(message) => {
            return crate::envelope::err(crate::envelope::InvalidParams::validation(message))
                .into_response()
        }
    };
    let status = match parse_status_opt(query.status.as_deref()) {
        Ok(status) => status,
        Err(message) => {
            return crate::envelope::err(crate::envelope::InvalidParams::validation(message))
                .into_response()
        }
    };
    let execution_type = match parse_execution_type_opt(query.execution_type.as_deref()) {
        Ok(execution_type) => execution_type,
        Err(message) => {
            return crate::envelope::err(crate::envelope::InvalidParams::validation(message))
                .into_response()
        }
    };
    let (limit, offset) = resolve_page_fields(query.limit, query.offset);
    let filter = wf_api::AgentExecutionFilter {
        status,
        agent_id: query.agent_id,
        execution_type,
        started_from: query.started_from,
        started_to: query.started_to,
        directory: scope_dir(&scope),
        session_shape: None,
    };
    match wf_api::agent::agent_execution_registry::summaries(&state.ctx, Some(&filter)).await {
        Ok(mut summaries) => {
            if !order_desc {
                summaries.reverse();
            }
            let window = summaries
                .into_iter()
                .skip(offset as usize)
                .take(fetch_size(limit) as usize)
                .collect();
            ok_page(window, limit, offset).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/agent-executions/count",
    tag = "agent",
    params(AgentExecutionsCountQuery),
    responses(
        (status = 200, description = "Agent execution count", body = crate::envelope::ApiEnvelope<crate::api::agent::executions::AgentExecutionCountView>),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_agent_executions_count(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Query(query): Query<AgentExecutionsCountQuery>,
) -> impl IntoResponse {
    let status = match parse_status_opt(query.status.as_deref()) {
        Ok(status) => status,
        Err(message) => {
            return crate::envelope::err(crate::envelope::InvalidParams::validation(message))
                .into_response()
        }
    };
    let execution_type = match parse_execution_type_opt(query.execution_type.as_deref()) {
        Ok(execution_type) => execution_type,
        Err(message) => {
            return crate::envelope::err(crate::envelope::InvalidParams::validation(message))
                .into_response()
        }
    };
    let filter = wf_api::AgentExecutionFilter {
        status,
        agent_id: query.agent_id,
        execution_type,
        started_from: query.started_from,
        started_to: query.started_to,
        directory: scope_dir(&scope),
        session_shape: None,
    };
    match wf_api::agent::agent_execution_registry::count_filtered(&state.ctx, Some(&filter)).await {
        Ok(count) => ok(AgentExecutionCountView { count }).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/agent-executions/{id}",
    tag = "agent",
    params(IdPath),
    responses(
        (status = 200, description = "Agent execution found", body = crate::envelope::ApiEnvelope<serde_json::Value>),
        (status = 404, description = "Not found", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_agent_execution(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    if let Err(e) = crate::directory::require_agent_owner(&state.ctx, &scope, &path.id).await {
        return error_response(e);
    }
    match wf_api::agent::get_agent_execution(&state.ctx.storage, &path.id).await {
        Ok(execution) => ok(execution).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/agent-executions/{id}",
    tag = "agent",
    params(IdPath),
    responses(
        (status = 200, description = "Agent execution deleted", body = crate::envelope::ApiEnvelope<bool>),
        (status = 404, description = "Not found", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_agent_execution(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    if let Err(e) = crate::directory::require_agent_owner(&state.ctx, &scope, &path.id).await {
        return error_response(e);
    }
    match wf_api::agent::delete_agent_execution(&state.ctx.storage, &path.id).await {
        Ok(deleted) => ok(deleted).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/agent-executions/by-definition/{defId}",
    tag = "agent",
    params(DefIdPath, ListQuery),
    responses(
        (status = 200, description = "List of executions for definition", body = crate::envelope::ApiEnvelope<crate::paged::PageView<serde_json::Value>>),
        (status = 400, description = "Invalid query parameters", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_executions_by_definition(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Path(path): Path<DefIdPath>,
    Query(query): Query<ListQuery>,
) -> impl IntoResponse {
    let (limit, offset) = resolve_page(&query);
    match wf_api::agent::list_executions_by_definition(&state.ctx.storage, &path.def_id).await {
        Ok(executions) => {
            let window = executions
                .into_iter()
                .filter(|execution| {
                    crate::directory::check_owner(&scope, execution.directory.as_deref())
                })
                .skip(offset as usize)
                .take(fetch_size(limit) as usize)
                .collect();
            ok_page(window, limit, offset).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/agent-executions/stats",
    tag = "agent",
    responses(
        (status = 200, description = "Agent execution statistics", body = crate::envelope::ApiEnvelope<serde_json::Value>),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_execution_statistics(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
) -> impl IntoResponse {
    let filter = wf_api::agent::agent_loop_registry::AgentLoopFilter {
        directory: scope
            .as_ref()
            .map(|scope| scope.directory.to_string_lossy().into_owned()),
        ..Default::default()
    };
    match wf_api::agent::agent_loop_registry::statistics_in(&state.ctx, Some(&filter)).await {
        Ok(stats) => ok(stats).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/agent-executions/by-status/{status}",
    tag = "agent",
    params(crate::extract::StatusPath, ListQuery),
    responses(
        (status = 200, description = "Executions by status", body = crate::envelope::ApiEnvelope<crate::paged::PageView<serde_json::Value>>),
        (status = 400, description = "Invalid status", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_executions_by_status(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Path(path): Path<crate::extract::StatusPath>,
    Query(query): Query<ListQuery>,
) -> impl IntoResponse {
    let (limit, offset) = resolve_page(&query);
    let status = match path.status.parse::<wf_types::ExecutionStatus>() {
        Ok(status) => status,
        Err(_) => {
            return crate::envelope::err(crate::envelope::InvalidParams::validation(format!(
                "unknown agent execution status: {}",
                path.status
            )))
            .into_response()
        }
    };
    let result = wf_api::agent::agent_execution_registry::summaries(
        &state.ctx,
        Some(&wf_api::AgentExecutionFilter {
            status: Some(status),
            directory: scope_dir(&scope),
            ..Default::default()
        }),
    )
    .await;
    match result {
        Ok(summaries) => {
            let window = summaries
                .into_iter()
                .skip(offset as usize)
                .take(fetch_size(limit) as usize)
                .collect();
            ok_page(window, limit, offset).into_response()
        }
        Err(e) => error_response(e),
    }
}

// ── agent checkpoints ─────────────────────────────────────────────

#[derive(Deserialize, ToSchema)]
pub(crate) struct CreateCheckpointBody {
    /// Optional description for the checkpoint
    description: Option<String>,
}

async fn ensure_agent_domain(
    ctx: &wf_api::ApiContext,
    id: &str,
) -> Result<wf_api::ExecutionDomain, wf_api::ApiError> {
    wf_api::ensure_execution_domain(ctx, id, wf_api::ExecutionDomain::AgentLoop).await
}

#[utoipa::path(
    post,
    path = "/api/v1/agent-loops/{id}/checkpoints",
    operation_id = "post_agent_loops_id_checkpoints",
    tag = "agent",
    params(IdPath),
    request_body = CreateCheckpointBody,
    responses(
        (status = 200, description = "Checkpoint created", body = crate::envelope::ApiEnvelope<serde_json::Value>),
        (status = 404, description = "Agent loop not found", body = crate::envelope::ErrorResponse),
        (status = 400, description = "Invalid request body", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_create_checkpoint(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Path(path): Path<IdPath>,
    Json(body): Json<CreateCheckpointBody>,
) -> impl IntoResponse {
    if let Err(e) = ensure_agent_domain(&state.ctx, &path.id).await {
        return error_response(e);
    }
    if let Err(e) = crate::directory::require_agent_owner(&state.ctx, &scope, &path.id).await {
        return error_response(e);
    }
    match wf_api::agent::agent_checkpoint::create(&state.ctx, &path.id, body.description).await {
        Ok(checkpoint) => ok(checkpoint).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/agent-loops/{id}/checkpoints",
    operation_id = "get_agent_loops_id_checkpoints",
    tag = "agent",
    params(IdPath, ListQuery),
    responses(
        (status = 200, description = "List of checkpoints", body = crate::envelope::ApiEnvelope<crate::paged::PageView<serde_json::Value>>),
        (status = 404, description = "Agent loop not found", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_checkpoints(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Path(path): Path<IdPath>,
    Query(query): Query<ListQuery>,
) -> impl IntoResponse {
    if let Err(e) = ensure_agent_domain(&state.ctx, &path.id).await {
        return error_response(e);
    }
    if let Err(e) = crate::directory::require_agent_owner(&state.ctx, &scope, &path.id).await {
        return error_response(e);
    }
    let (limit, offset) = resolve_page(&query);
    match wf_api::agent::agent_checkpoint::list(&state.ctx, &path.id).await {
        Ok(checkpoints) => {
            let window = checkpoints
                .into_iter()
                .skip(offset as usize)
                .take(fetch_size(limit) as usize)
                .collect();
            ok_page(window, limit, offset).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/agent-loops/{id}/checkpoints/{cid}/restore",
    operation_id = "post_agent_loops_id_checkpoints_cid_restore",
    tag = "agent",
    params(crate::extract::IdCidPath),
    responses(
        (status = 200, description = "Checkpoint restored", body = crate::envelope::ApiEnvelope<serde_json::Value>),
        (status = 404, description = "Not found", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_restore_checkpoint(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Path(path): Path<crate::extract::IdCidPath>,
) -> impl IntoResponse {
    if let Err(e) = ensure_agent_domain(&state.ctx, &path.id).await {
        return error_response(e);
    }
    if let Err(e) = crate::directory::require_agent_owner(&state.ctx, &scope, &path.id).await {
        return error_response(e);
    }
    if let Err(e) = wf_api::checkpoint::ensure_checkpoint_domain(
        &state.ctx,
        &path.cid,
        wf_api::ExecutionDomain::AgentLoop,
    )
    .await
    {
        return error_response(e);
    }
    match wf_api::agent::agent_checkpoint::restore(&state.ctx, &path.id, &path.cid).await {
        Ok(checkpoint) => ok(checkpoint).into_response(),
        Err(e) => error_response(e),
    }
}

/// Resume mode for checkpoint resume: `branch` (default) continues under a
/// fresh execution id; `in_place` continues under the source execution id.
#[derive(Deserialize, Default, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ResumeCheckpointMode {
    #[default]
    Branch,
    InPlace,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ResumeCheckpointBody {
    #[serde(default)]
    #[schema(value_type = String)]
    mode: ResumeCheckpointMode,
    #[serde(flatten)]
    run: super::loops::RunAgentLoopBody,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct AgentResumeView {
    agent_loop_id: String,
    result: Value,
    iterations: u32,
}

/// Resume an agent loop from one of its engine checkpoints and run it to
/// completion: `mode: "branch"` (default) forks under a fresh execution id,
/// `mode: "in_place"` continues under the source execution id (the source
/// must be terminal or paused). The remaining body fields mirror
/// `/agent-loops/{id}/run` (model, message, hooks, tool visibility, ...).
#[utoipa::path(
    post,
    path = "/api/v1/agent-loops/{id}/checkpoints/{cid}/resume",
    tag = "agent",
    params(crate::extract::IdCidPath),
    request_body = ResumeCheckpointBody,
    responses(
        (status = 200, description = "Agent loop resumed from checkpoint", body = crate::envelope::ApiEnvelope<crate::api::agent::executions::AgentResumeView>),
        (status = 404, description = "Not found", body = crate::envelope::ErrorResponse),
        (status = 400, description = "Invalid request body", body = crate::envelope::ErrorResponse),
        (status = 409, description = "Invalid mode for checkpoint state", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_resume_checkpoint(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Path(path): Path<crate::extract::IdCidPath>,
    Json(body): Json<ResumeCheckpointBody>,
) -> impl IntoResponse {
    // The checkpoint is validated first: resuming from a checkpoint that
    // does not exist is an invalid request (400), never a routing failure.
    // A checkpoint that exists but belongs to another domain stays a
    // domain-mismatch error from the ownership check below.
    if let Err(e) = wf_api::checkpoint::ensure_checkpoint_domain(
        &state.ctx,
        &path.cid,
        wf_api::ExecutionDomain::AgentLoop,
    )
    .await
    {
        return error_response(match e {
            wf_api::ApiError::NotFound { .. } => {
                wf_api::ApiError::Validation(format!("unknown checkpoint id [{}]", path.cid))
            }
            other => other,
        });
    }
    if let Err(e) = ensure_agent_domain(&state.ctx, &path.id).await {
        return error_response(e);
    }
    if let Err(e) = crate::directory::require_agent_owner(&state.ctx, &scope, &path.id).await {
        return error_response(e);
    }
    if let Err(e) = crate::directory::require_agent_owner(&state.ctx, &scope, &path.id).await {
        return error_response(e);
    }
    let in_place = body.mode == ResumeCheckpointMode::InPlace;
    let run_params = match super::loops::params_from_body(&state, &scope, body.run).await {
        Ok(params) => params,
        Err(e) => return error_response(e),
    };
    match wf_api::agent::agent_execution::resume_from_checkpoint(
        &state.ctx, &path.id, &path.cid, run_params, in_place,
    )
    .await
    {
        Ok(output) => ok(AgentResumeView {
            agent_loop_id: output.agent_loop_id.to_string(),
            result: output.result,
            iterations: output.iterations,
        })
        .into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/agent-loops/{id}/checkpoints/chain",
    operation_id = "get_agent_loops_id_checkpoints_chain",
    tag = "agent",
    params(IdPath),
    responses(
        (status = 200, description = "Checkpoint chain", body = crate::envelope::ApiEnvelope<crate::paged::CappedView<crate::api::checkpoint::views::CheckpointDoc>>),
        (status = 404, description = "Not found", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_checkpoint_chain(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    if let Err(e) = ensure_agent_domain(&state.ctx, &path.id).await {
        return error_response(e);
    }
    if let Err(e) = crate::directory::require_agent_owner(&state.ctx, &scope, &path.id).await {
        return error_response(e);
    }
    match wf_api::agent::agent_checkpoint::chain(&state.ctx, &path.id).await {
        Ok(chain) => ok_capped(chain, MAX_CHAIN_ENTRIES).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/agent-loops/{id}/checkpoints",
    tag = "agent",
    params(IdPath),
    responses(
        (status = 200, description = "Checkpoints deleted", body = crate::envelope::ApiEnvelope<serde_json::Value>),
        (status = 404, description = "Not found", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_checkpoints(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    if let Err(e) = ensure_agent_domain(&state.ctx, &path.id).await {
        return error_response(e);
    }
    if let Err(e) = crate::directory::require_agent_owner(&state.ctx, &scope, &path.id).await {
        return error_response(e);
    }
    match wf_api::agent::agent_checkpoint::delete_for(&state.ctx, &path.id).await {
        Ok(removed) => ok(removed).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/agent-loops/{id}/checkpoints/{cid}",
    operation_id = "delete_agent_loops_id_checkpoints_cid",
    tag = "agent",
    params(crate::extract::IdCidPath),
    responses(
        (status = 200, description = "Checkpoint deleted", body = crate::envelope::ApiEnvelope<bool>),
        (status = 404, description = "Agent loop or checkpoint not found", body = crate::envelope::ErrorResponse),
        (status = 400, description = "Checkpoint belongs to another loop or domain", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_checkpoint(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
    Path(path): Path<crate::extract::IdCidPath>,
) -> impl IntoResponse {
    if let Err(e) = ensure_agent_domain(&state.ctx, &path.id).await {
        return error_response(e);
    }
    if let Err(e) = crate::directory::require_agent_owner(&state.ctx, &scope, &path.id).await {
        return error_response(e);
    }
    match wf_api::agent::agent_checkpoint::delete_single(&state.ctx, &path.id, &path.cid).await {
        Ok(deleted) => ok(deleted).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/agent-checkpoints/stats",
    tag = "agent",
    responses(
        (status = 200, description = "Checkpoint statistics", body = crate::envelope::ApiEnvelope<serde_json::Value>),
        (status = 404, description = "Not found", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_checkpoint_statistics(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<crate::directory::DirectoryScope>>,
) -> impl IntoResponse {
    let directory = scope
        .as_ref()
        .map(|scope| scope.directory.to_string_lossy().into_owned());
    match wf_api::agent::agent_checkpoint::statistics_in(&state.ctx, None, directory.as_deref())
        .await
    {
        Ok(stats) => ok(stats).into_response(),
        Err(e) => error_response(e),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::Body as AxBody;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;
    use wf_api::ApiContext;

    fn make_ctx() -> Arc<ApiContext> {
        Arc::new(ApiContext::new(
            wf_storage::context::StorageContext::new_memory(),
            Arc::new(wf_resource::registry::ResourceRegistries::new()),
        ))
    }

    #[tokio::test]
    async fn resume_checkpoint_route_rejects_unknown_checkpoint() {
        // The route exists and reaches the ownership check without any LLM
        // involvement: an unknown checkpoint id is a client error, never a
        // routing failure.
        let app = crate::router::api_router(make_ctx());
        let body = serde_json::json!({
            "mode": "in_place",
            "agent_id": "agent-1",
            "model": "mock",
            "message": "hi",
        });
        let request = Request::builder()
            .method("POST")
            .uri("/api/v1/agent-loops/loop-1/checkpoints/cid-1/resume")
            .header("content-type", "application/json")
            .body(AxBody::from(serde_json::to_string(&body).unwrap()))
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_ne!(response.status(), StatusCode::NOT_FOUND);
        assert!(
            response.status().is_client_error(),
            "unknown checkpoint must be a client error, got {}",
            response.status()
        );
    }
}
