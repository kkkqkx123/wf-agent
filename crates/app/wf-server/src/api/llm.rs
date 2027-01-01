//! LLM domain: direct generation (single/batch/stream/token-count) and LLM
//! profile management (CRUD / default / export-import / templates). Script
//! and tool registries live in the sibling modules `scripts` and `tools`.

use std::convert::Infallible;
use utoipa::{IntoParams, ToSchema};

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::Value;

use wf_api::{LlmProfile, LlmRequest};

use crate::envelope::{error_response, ok};
use crate::extract::{IdPath, NamePath};
use crate::paged::{fetch_size, ok_page, resolve_page_fields};
use crate::router::ApiState;
use crate::sse::sse_response;
pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        // ── LLM generation ──
        .route("/llm/generate", post(handle_generate))
        .route("/llm/generate-batch", post(handle_generate_batch))
        .route("/llm/generate-stream", post(handle_generate_stream))
        .route("/llm/count-tokens", post(handle_count_tokens))
        // ── LLM profiles ──
        .route(
            "/llm/profiles",
            get(handle_list_profiles).post(handle_create_profile),
        )
        .route(
            "/llm/profiles/{id}",
            get(handle_get_profile)
                .put(handle_update_profile)
                .delete(handle_delete_profile),
        )
        .route("/llm/profiles/{id}/default", post(handle_set_default))
        .route("/llm/profiles/default", get(handle_get_default))
        .route("/llm/profiles/{id}/export", get(handle_export_profile))
        .route("/llm/profiles/import", post(handle_import_profile))
        .route("/llm/profiles/export-all", get(handle_export_all_profiles))
        .route("/llm/profiles/import-all", post(handle_import_all_profiles))
        .route(
            "/llm/profile-templates",
            get(handle_list_templates).post(handle_add_template),
        )
        .route("/llm/profile-templates", delete(handle_remove_template))
        .route(
            "/llm/profile-templates/{name}",
            get(handle_get_template_by_name),
        )
        .route("/llm/profiles/validate", post(handle_validate_profile))
        .route(
            "/llm/profiles/from-template",
            post(handle_create_from_template),
        )
        // ── LLM providers ──
        .route(
            "/llm/providers",
            get(handle_list_providers).post(handle_create_provider),
        )
        .route(
            "/llm/providers/{id}",
            get(handle_get_provider).delete(handle_delete_provider),
        )
        .route("/llm/providers/{id}/models", get(handle_list_models))
        .route("/llm/models", get(handle_list_all_models))
        // ── LLM runtime catalog ──
        .route("/llm/catalog", get(handle_catalog_status))
        .route("/llm/catalog/refresh", post(handle_catalog_refresh))
        // ── LLM auth ──
        .route("/llm/auth", get(handle_list_auth_providers))
        .route("/llm/auth/login", post(handle_auth_login_start))
        .route("/llm/auth/login/{id}", get(handle_auth_login_poll))
        .route(
            "/llm/auth/login/{id}/submit",
            post(handle_auth_login_submit),
        )
        .route(
            "/llm/auth/login/{id}/cancel",
            post(handle_auth_login_cancel),
        )
        .route("/llm/auth/logout", post(handle_auth_logout))
        .route(
            "/llm/proxy-credentials",
            get(handle_list_proxy_credentials).post(handle_set_proxy_credential),
        )
        .route(
            "/llm/proxy-credentials/{id}",
            delete(handle_delete_proxy_credential),
        )
        // ── LLM probe console ──
        .route("/llm/probe/run", post(handle_probe_run))
        .route("/llm/probe/batch", post(handle_probe_batch))
        .route("/llm/probe/models", post(handle_probe_models))
        .route("/llm/probe/stream", post(handle_probe_stream))
}

// ── LLM probe console ────────────────────────────────────────────
//
// The console sends an operator-written request and returns the raw
// response, so these handlers only validate the envelope and hand off. An
// unreachable endpoint is a *result* (200 with a failed verdict), not an
// HTTP error: the caller must be able to tell "the server broke" from "the
// address you typed is wrong".

fn decode_probe_case(value: Value) -> Result<wf_api::llm::probe::ProbeCase, Response> {
    serde_json::from_value(value)
        .map_err(|err| error_response(wf_api::ApiError::Validation(err.to_string())))
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/probe/run",
    tag = "llm",
    request_body = serde_json::Value,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_probe_run(
    State(state): State<ApiState>,
    Json(value): Json<Value>,
) -> Response {
    let case = match decode_probe_case(value) {
        Ok(case) => case,
        Err(response) => return response,
    };
    match wf_api::llm::probe::run(&state.ctx, &case).await {
        Ok(report) => ok(report).into_response(),
        Err(err) => error_response(err),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/probe/batch",
    tag = "llm",
    request_body = serde_json::Value,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_probe_batch(
    State(state): State<ApiState>,
    Json(value): Json<Value>,
) -> Response {
    let request: wf_api::llm::probe::ProbeBatchRequest = match serde_json::from_value(value) {
        Ok(request) => request,
        Err(err) => return error_response(wf_api::ApiError::Validation(err.to_string())),
    };
    match wf_api::llm::probe::run_batch(&state.ctx, &request).await {
        Ok(report) => ok(report).into_response(),
        Err(err) => error_response(err),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/probe/models",
    tag = "llm",
    request_body = serde_json::Value,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_probe_models(
    State(state): State<ApiState>,
    Json(value): Json<Value>,
) -> Response {
    let request: wf_api::llm::probe::ModelsRequest = match serde_json::from_value(value) {
        Ok(request) => request,
        Err(err) => return error_response(wf_api::ApiError::Validation(err.to_string())),
    };
    match wf_api::llm::probe::list_models(&state.ctx, &request).await {
        Ok(report) => ok(report).into_response(),
        Err(err) => error_response(err),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/probe/stream",
    tag = "llm",
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Server-sent events stream", content_type = "text/event-stream"),
        (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_probe_stream(
    State(state): State<ApiState>,
    Json(value): Json<Value>,
) -> Response {
    let case = match decode_probe_case(value) {
        Ok(case) => case,
        Err(response) => return response,
    };
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<wf_api::llm::probe::ProbeFrame>();
    let ctx = std::sync::Arc::clone(&state.ctx);
    let sender = tx.clone();
    tokio::spawn(async move {
        if let Err(err) = wf_api::llm::probe::stream(&ctx, &case, sender.clone()).await {
            let _ = sender.send(wf_api::llm::probe::ProbeFrame::Failed {
                error: err.to_string(),
            });
        }
    });
    let frames = futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|frame| {
            let payload = serde_json::to_string(&frame).unwrap_or_else(|_| "{}".to_string());
            let bytes = Bytes::from(format!("data: {payload}\n\n"));
            (Ok::<_, Infallible>(bytes), rx)
        })
    });
    sse_response(frames)
}

// ── LLM generation ────────────────────────────────────────────────

#[utoipa::path(
    post,
    path = "/api/v1/llm/generate",
    tag = "llm",
    request_body = serde_json::Value,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_generate(
    State(state): State<ApiState>,
    Json(request): Json<LlmRequest>,
) -> impl IntoResponse {
    match wf_api::llm::generate(&state.ctx, &request).await {
        Ok(result) => ok(result).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/generate-batch",
    tag = "llm",
    request_body = serde_json::Value,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_generate_batch(
    State(state): State<ApiState>,
    Json(requests): Json<Vec<LlmRequest>>,
) -> impl IntoResponse {
    match wf_api::llm::generate_batch(&state.ctx, &requests).await {
        Ok(results) => ok(results).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/generate-stream",
    tag = "llm",
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Server-sent events stream", content_type = "text/event-stream"),
        (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_generate_stream(
    State(state): State<ApiState>,
    Json(request): Json<LlmRequest>,
) -> Response {
    let stream = match wf_api::llm::generate_stream(&state.ctx, &request).await {
        Ok(stream) => stream,
        Err(e) => return error_response(e),
    };
    let events = futures::stream::unfold(stream, |mut stream| async move {
        match stream.next().await {
            Some(Ok(event)) => {
                let payload = serde_json::to_string(&event).unwrap_or_else(|_| "{}".into());
                let frame = format!("data: {payload}\n\n");
                Some((Ok::<_, Infallible>(Bytes::from(frame)), stream))
            }
            Some(Err(err)) => {
                // A transport failure is reported as an in-band error frame, so
                // the message has to stay valid JSON.
                let payload = serde_json::json!({
                    "event_type": "error",
                    "error": err.to_string(),
                });
                let frame = format!("data: {payload}\n\n");
                Some((Ok::<_, Infallible>(Bytes::from(frame)), stream))
            }
            None => None,
        }
    });
    sse_response(events)
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/count-tokens",
    tag = "llm",
    request_body = serde_json::Value,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_count_tokens(
    State(state): State<ApiState>,
    Json(request): Json<LlmRequest>,
) -> impl IntoResponse {
    match wf_api::llm::count_tokens(&state.ctx, &request).await {
        Ok(result) => ok(result).into_response(),
        Err(e) => error_response(e),
    }
}

// ── LLM profiles ──────────────────────────────────────────────────

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ListProfilesQuery {
    id: Option<String>,
    name: Option<String>,
    format: Option<String>,
    model: Option<String>,
    /// Page limit
    limit: Option<u64>,
    /// Page offset
    offset: Option<u64>,
}

#[utoipa::path(
    get,
    path = "/api/v1/llm/profiles",
    operation_id = "get_llm_profiles",
    tag = "llm",
    params(ListProfilesQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<crate::paged::PageView<serde_json::Value>>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_profiles(
    State(state): State<ApiState>,
    Query(query): Query<ListProfilesQuery>,
) -> impl IntoResponse {
    let filter = wf_api::LlmProfileFilter {
        id: query.id,
        name: query.name,
        format: query
            .format
            .as_deref()
            .and_then(|p| serde_json::from_value(serde_json::json!(p)).ok()),
        model: query.model,
    };
    match wf_api::llm::llm_profile::query(&state.ctx, &filter).await {
        Ok(profiles) => {
            let (limit, offset) = resolve_page_fields(query.limit, query.offset);
            let window = profiles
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
    path = "/api/v1/llm/profiles",
    tag = "llm",
    request_body = serde_json::Value,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<crate::api::system::dependencies::PromoteReportDoc>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_create_profile(
    State(state): State<ApiState>,
    Json(profile): Json<wf_api::LlmProfile>,
) -> impl IntoResponse {
    match wf_api::llm::llm_profile::create_with_impact(&state.ctx, &profile).await {
        Ok(report) => ok(crate::api::system::dependencies::PromoteReportDoc::from(
            report,
        ))
        .into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/llm/profiles/{id}",
    operation_id = "get_llm_profiles_id",
    tag = "llm",
    params(IdPath),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_profile(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::llm::llm_profile::get(&state.ctx, &path.id).await {
        Ok(profile) => ok(profile).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    put,
    path = "/api/v1/llm/profiles/{id}",
    operation_id = "put_llm_profiles_id",
    tag = "llm",
    params(IdPath),
    request_body = serde_json::Value,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<crate::api::system::dependencies::PromoteReportDoc>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_update_profile(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    Json(mut profile): Json<wf_api::LlmProfile>,
) -> impl IntoResponse {
    profile.id = path.id;
    match wf_api::llm::llm_profile::update_with_impact(&state.ctx, &profile).await {
        Ok(report) => {
            if report.has_errors() {
                tracing::warn!(
                    profile_id = %profile.id,
                    errors = report.error_count,
                    warnings = report.warning_count,
                    "LLM profile updated; dependent resources now fail validation"
                );
            }
            ok(crate::api::system::dependencies::PromoteReportDoc::from(
                report,
            ))
            .into_response()
        }
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/llm/profiles/{id}",
    operation_id = "delete_llm_profiles_id",
    tag = "llm",
    params(IdPath),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<crate::api::system::dependencies::PromoteReportDoc>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_profile(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::llm::llm_profile::delete_with_impact(&state.ctx, &path.id).await {
        Ok(report) => ok(crate::api::system::dependencies::PromoteReportDoc::from(
            report,
        ))
        .into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/profiles/{id}/default",
    tag = "llm",
    params(IdPath),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_set_default(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::llm::llm_profile::set_default_with_event(&state.ctx, &path.id).await {
        Ok(()) => ok(()).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/llm/profiles/default",
    tag = "llm",
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_default(State(state): State<ApiState>) -> impl IntoResponse {
    match wf_api::llm::llm_profile::get_default(&state.ctx).await {
        Ok(profile) => ok(profile).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/llm/profiles/{id}/export",
    tag = "llm",
    params(IdPath),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_export_profile(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::llm::llm_profile::export_json(&state.ctx, &path.id).await {
        Ok(json) => ok(json).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ImportProfileBody {
    json: String,
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/profiles/import",
    tag = "llm",
    request_body = ImportProfileBody,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_import_profile(
    State(state): State<ApiState>,
    Json(body): Json<ImportProfileBody>,
) -> impl IntoResponse {
    match wf_api::llm::llm_profile::import_json(&state.ctx, &body.json).await {
        Ok(id) => ok(id).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/llm/profiles/export-all",
    tag = "llm",
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_export_all_profiles(State(state): State<ApiState>) -> impl IntoResponse {
    match wf_api::llm::llm_profile::export_all_json(&state.ctx).await {
        Ok(json) => ok(json).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/profiles/import-all",
    tag = "llm",
    request_body = ImportProfileBody,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_import_all_profiles(
    State(state): State<ApiState>,
    Json(body): Json<ImportProfileBody>,
) -> impl IntoResponse {
    match wf_api::llm::llm_profile::import_all_json(&state.ctx, &body.json).await {
        Ok(ids) => ok(ids).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/llm/profile-templates",
    tag = "llm",
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_templates(State(state): State<ApiState>) -> impl IntoResponse {
    // Bounded in-memory catalog (built-in plus custom templates); retained as
    // a bare array with no pagination.
    match wf_api::llm::llm_profile::list_templates(&state.ctx).await {
        Ok(templates) => ok(templates).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/profile-templates",
    tag = "llm",
    request_body = serde_json::Value,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_add_template(
    State(state): State<ApiState>,
    Json(template): Json<wf_api::LlmProfileTemplate>,
) -> impl IntoResponse {
    match wf_api::llm::llm_profile::add_template(&state.ctx, template).await {
        Ok(()) => ok(()).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct TemplateNameQuery {
    name: String,
}

#[utoipa::path(
    delete,
    path = "/api/v1/llm/profile-templates",
    tag = "llm",
    params(TemplateNameQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_remove_template(
    State(state): State<ApiState>,
    Query(query): Query<TemplateNameQuery>,
) -> impl IntoResponse {
    match wf_api::llm::llm_profile::remove_template(&state.ctx, &query.name).await {
        Ok(removed) => ok(removed).into_response(),
        Err(e) => error_response(e),
    }
}

/// Single profile template by name (built-in or custom).
#[utoipa::path(
    get,
    path = "/api/v1/llm/profile-templates/{name}",
    tag = "llm",
    params(NamePath),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_template_by_name(
    State(state): State<ApiState>,
    Path(path): Path<NamePath>,
) -> impl IntoResponse {
    match wf_api::llm::llm_profile::get_template(&state.ctx, &path.name).await {
        Ok(Some(template)) => ok(template).into_response(),
        Ok(None) => error_response(wf_api::ApiError::not_found("template", &path.name)),
        Err(e) => error_response(e),
    }
}

/// Validate an LLM profile without persisting it.
#[utoipa::path(
    post,
    path = "/api/v1/llm/profiles/validate",
    tag = "llm",
    request_body = serde_json::Value,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_validate_profile(
    State(state): State<ApiState>,
    Json(profile): Json<LlmProfile>,
) -> impl IntoResponse {
    let (valid, errors) = wf_api::llm::llm_profile::validate(&state.ctx, &profile);
    ok(serde_json::json!({ "valid": valid, "errors": errors })).into_response()
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct CreateFromTemplateBody {
    template_name: String,
    overrides: Value,
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/profiles/from-template",
    tag = "llm",
    request_body = CreateFromTemplateBody,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_create_from_template(
    State(state): State<ApiState>,
    Json(body): Json<CreateFromTemplateBody>,
) -> impl IntoResponse {
    match wf_api::llm::llm_profile::create_from_template(
        &state.ctx,
        &body.template_name,
        &body.overrides,
    )
    .await
    {
        Ok(id) => ok(id).into_response(),
        Err(e) => error_response(e),
    }
}

// ── LLM providers ─────────────────────────────────────────────────

#[utoipa::path(
    get,
    path = "/api/v1/llm/providers",
    tag = "llm",
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_providers(State(state): State<ApiState>) -> impl IntoResponse {
    match wf_api::llm::llm_provider::list(&state.ctx).await {
        Ok(providers) => ok(providers).into_response(),
        Err(e) => error_response(e),
    }
}

// ── LLM auth ──────────────────────────────────────────────────────

#[derive(Deserialize, ToSchema)]
pub(crate) struct AuthLoginBody {
    provider_id: String,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct AuthSubmitBody {
    input: String,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct AuthLogoutBody {
    provider_id: String,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ProxyCredentialBody {
    route: String,
    username: String,
    password: String,
}

#[utoipa::path(
    get,
    path = "/api/v1/llm/auth",
    tag = "llm",
    responses((status = 200, description = "Declared auth surfaces with stored-credential flags (never secrets)", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Auth not configured on this host", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_auth_providers(State(state): State<ApiState>) -> impl IntoResponse {
    match wf_api::llm::llm_auth::list_auth_providers(&state.ctx).await {
        Ok(providers) => ok(providers).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/auth/login",
    tag = "llm",
    request_body = AuthLoginBody,
    responses((status = 200, description = "Session started; first state carries the challenge events or an input prompt", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 404, description = "Unknown provider", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_auth_login_start(
    State(state): State<ApiState>,
    Json(body): Json<AuthLoginBody>,
) -> impl IntoResponse {
    match wf_api::llm::llm_auth::login_start(&state.ctx, &body.provider_id).await {
        Ok((session_id, login_state)) => {
            // PKCE loopback sessions bind a local listener inside the host.
            // HTTP frontends cannot hold that listener, so the host waits for
            // the browser callback here and completes (or fails) the session;
            // frontends observe the result through the normal poll endpoint.
            let ctx = state.ctx.clone();
            let sid = session_id.clone();
            tokio::spawn(async move {
                match wf_api::llm::llm_auth::login_take_loopback(&ctx, &sid).await {
                    Ok(Some(listener)) => match listener.wait_for_code().await {
                        Ok(code) => {
                            if let Err(err) =
                                wf_api::llm::llm_auth::login_submit(&ctx, &sid, code).await
                            {
                                let _ =
                                    wf_api::llm::llm_auth::login_fail(&ctx, &sid, err.to_string())
                                        .await;
                            }
                        }
                        Err(err) => {
                            let _ = wf_api::llm::llm_auth::login_fail(&ctx, &sid, err.to_string())
                                .await;
                        }
                    },
                    Ok(None) => {}
                    Err(err) => {
                        let _ =
                            wf_api::llm::llm_auth::login_fail(&ctx, &sid, err.to_string()).await;
                    }
                }
            });
            ok(serde_json::json!({
                "session_id": session_id,
                "state": login_state,
            }))
            .into_response()
        }
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/llm/auth/login/{id}",
    tag = "llm",
    params(IdPath),
    responses((status = 200, description = "Current login session state", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Unknown session", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_auth_login_poll(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::llm::llm_auth::login_poll(&state.ctx, &path.id).await {
        Ok(login_state) => ok(login_state).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/auth/login/{id}/submit",
    tag = "llm",
    params(IdPath),
    request_body = AuthSubmitBody,
    responses((status = 200, description = "Session state after the submitted input", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Unknown session", body = crate::envelope::ErrorResponse), (status = 409, description = "Session is not awaiting input", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_auth_login_submit(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    Json(body): Json<AuthSubmitBody>,
) -> impl IntoResponse {
    match wf_api::llm::llm_auth::login_submit(&state.ctx, &path.id, body.input).await {
        Ok(login_state) => ok(login_state).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/auth/login/{id}/cancel",
    tag = "llm",
    params(IdPath),
    responses((status = 200, description = "Session cancelled", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_auth_login_cancel(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::llm::llm_auth::login_cancel(&state.ctx, &path.id).await {
        Ok(()) => ok(serde_json::json!({"cancelled": path.id})).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/auth/logout",
    tag = "llm",
    request_body = AuthLogoutBody,
    responses((status = 200, description = "Stored credential removed", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Unknown provider", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_auth_logout(
    State(state): State<ApiState>,
    Json(body): Json<AuthLogoutBody>,
) -> impl IntoResponse {
    match wf_api::llm::llm_auth::logout(&state.ctx, &body.provider_id).await {
        Ok(()) => ok(serde_json::json!({"logged_out": body.provider_id})).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/llm/proxy-credentials",
    tag = "llm",
    responses((status = 200, description = "Stored proxy credentials, metadata only (never passwords)", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_proxy_credentials(
    State(state): State<ApiState>,
) -> impl IntoResponse {
    match wf_api::llm::llm_auth::list_proxy_credentials(&state.ctx).await {
        Ok(credentials) => ok(credentials).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/proxy-credentials",
    tag = "llm",
    request_body = ProxyCredentialBody,
    responses((status = 200, description = "Proxy credential stored", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_set_proxy_credential(
    State(state): State<ApiState>,
    Json(body): Json<ProxyCredentialBody>,
) -> impl IntoResponse {
    match wf_api::llm::llm_auth::set_proxy_credential(
        &state.ctx,
        &body.route,
        &body.username,
        &body.password,
    )
    .await
    {
        Ok(()) => ok(serde_json::json!({"stored": body.route})).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/llm/proxy-credentials/{id}",
    tag = "llm",
    params(IdPath),
    responses((status = 200, description = "Proxy credential removed", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_proxy_credential(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    // The path id carries the proxy route with slashes encoded by the
    // frontend; query by exact route keeps one lookup path.
    match wf_api::llm::llm_auth::delete_proxy_credential(&state.ctx, &path.id).await {
        Ok(()) => ok(serde_json::json!({"deleted": path.id})).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/llm/providers",
    tag = "llm",
    request_body = serde_json::Value,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_create_provider(
    State(state): State<ApiState>,
    Json(provider): Json<wf_api::LlmProviderDefinition>,
) -> impl IntoResponse {
    match wf_api::llm::llm_provider::create(&state.ctx, &provider).await {
        Ok(()) => ok(provider.id).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/llm/providers/{id}",
    tag = "llm",
    params(IdPath),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_provider(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::llm::llm_provider::get(&state.ctx, &path.id).await {
        Ok(provider) => ok(provider).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/llm/providers/{id}",
    tag = "llm",
    params(IdPath),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_provider(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::llm::llm_provider::delete(&state.ctx, &path.id).await {
        Ok(()) => ok(()).into_response(),
        Err(e) => error_response(e),
    }
}

/// Unified model listing query: cached by default, explicit refresh on demand.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ListModelsQuery {
    /// Bypass the discovery cache for one call.
    #[serde(default)]
    pub refresh: bool,
}

/// Off-hot-path unified model listing for a provider definition.
#[utoipa::path(
    get,
    path = "/api/v1/llm/providers/{id}/models",
    tag = "llm",
    params(IdPath, ListModelsQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_models(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    Query(query): Query<ListModelsQuery>,
) -> impl IntoResponse {
    let result =
        wf_api::llm::llm_provider::list_models_enriched(&state.ctx, &path.id, query.refresh).await;
    match result {
        Ok(models) => ok(models).into_response(),
        Err(e) => error_response(e),
    }
}

/// Unified model listing across all registered providers.
#[utoipa::path(
    get,
    path = "/api/v1/llm/models",
    tag = "llm",
    params(ListModelsQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_all_models(
    State(state): State<ApiState>,
    Query(query): Query<ListModelsQuery>,
) -> impl IntoResponse {
    match wf_api::llm::llm_provider::list_all_models_enriched(&state.ctx, query.refresh).await {
        Ok(models) => ok(models).into_response(),
        Err(e) => error_response(e),
    }
}

/// Runtime LiteLLM catalog status: availability, source, fetch time,
/// retained counts per namespace, and refresh bookkeeping. Statistics
/// only — the snapshot contents never leave through this view. A catalog
/// that was never refreshed reports unavailable with zero counts.
#[utoipa::path(
    get,
    path = "/api/v1/llm/catalog",
    tag = "llm",
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_catalog_status(State(state): State<ApiState>) -> impl IntoResponse {
    ok(wf_api::llm::llm_provider::catalog_status(&state.ctx)).into_response()
}

/// Synchronously refresh the runtime LiteLLM catalog and return the
/// outcome summary. The source comes from host configuration only, so
/// the request carries no URL. A failed refresh keeps the held snapshot
/// serving and surfaces as an error.
#[utoipa::path(
    post,
    path = "/api/v1/llm/catalog/refresh",
    tag = "llm",
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Catalog refresh failed", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_catalog_refresh(State(state): State<ApiState>) -> impl IntoResponse {
    match wf_api::llm::llm_provider::refresh_catalog(&state.ctx).await {
        Ok(outcome) => ok(outcome).into_response(),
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

    async fn send(ctx: Arc<ApiContext>, uri: &str) -> Response {
        crate::router::api_router(ctx)
            .oneshot(Request::builder().uri(uri).body(AxBody::empty()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn llm_profile_and_registry_endpoints_are_reachable() {
        let ctx = make_ctx();
        for uri in [
            "/api/v1/llm/profiles",
            "/api/v1/llm/profiles/default",
            "/api/v1/llm/profile-templates",
            "/api/v1/llm/providers",
            "/api/v1/scripts",
            "/api/v1/scripts/search?q=test",
            "/api/v1/tools",
            "/api/v1/tools/search?q=bash",
            "/api/v1/tool-registry",
            "/api/v1/tool-registry/stats",
        ] {
            let response = send(ctx.clone(), uri).await;
            assert_eq!(response.status(), StatusCode::OK, "uri: {uri}");
        }

        // Single profile template by name resolves to a built-in template.
        let template = send(ctx.clone(), "/api/v1/llm/profile-templates/openai-chat").await;
        assert_eq!(template.status(), StatusCode::OK, "template by name");
        let unknown = send(ctx.clone(), "/api/v1/llm/profile-templates/does-not-exist").await;
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND, "unknown template");

        // Profile validation reports errors without persisting.
        let validated = crate::router::api_router(ctx.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/llm/profiles/validate")
                    .header("content-type", "application/json")
                    .body(AxBody::from(
                        serde_json::json!({
                            "id": "",
                            "name": "",
                            "model": "",
                            "format": "OPENAI_CHAT"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(validated.status(), StatusCode::OK, "validate profile");
        let body = json_body(validated).await;
        assert_eq!(body["data"]["valid"], false);
        assert!(!body["data"]["errors"].as_array().unwrap().is_empty());
    }

    async fn json_body(response: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn catalog_status_reports_empty_snapshot_before_refresh() {
        let ctx = make_ctx();
        let response = send(ctx, "/api/v1/llm/catalog").await;
        assert_eq!(response.status(), StatusCode::OK, "catalog status");
        let body = json_body(response).await;
        assert_eq!(body["data"]["available"], false);
        assert_eq!(body["data"]["retained_count"], 0);
        assert_eq!(body["data"]["upstream_count"], 0);
        assert_eq!(body["data"]["refreshing"], false);
    }

    const CATALOG_FIXTURE: &str = r#"{
        "gpt-4o": {
            "mode": "chat", "litellm_provider": "openai",
            "max_input_tokens": 128000, "max_output_tokens": 16384,
            "input_cost_per_token": 0.0000025, "output_cost_per_token": 0.00001
        }
    }"#;

    struct QueuedCatalogFetcher {
        outcomes: std::sync::Mutex<
            std::collections::VecDeque<Result<wf_llm_catalog::CatalogFetchOutcome, String>>,
        >,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl QueuedCatalogFetcher {
        fn new(outcomes: Vec<Result<wf_llm_catalog::CatalogFetchOutcome, String>>) -> Arc<Self> {
            Arc::new(Self {
                outcomes: std::sync::Mutex::new(outcomes.into_iter().collect()),
                calls: std::sync::atomic::AtomicUsize::new(0),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl wf_llm_catalog::CatalogFetcher for QueuedCatalogFetcher {
        async fn fetch(
            &self,
            _request: &wf_llm_catalog::CatalogFetchRequest,
        ) -> Result<wf_llm_catalog::CatalogFetchOutcome, String> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.outcomes
                .lock()
                .expect("outcomes lock")
                .pop_front()
                .expect("queued catalog outcome")
        }
    }

    fn catalog_body() -> Result<wf_llm_catalog::CatalogFetchOutcome, String> {
        Ok(wf_llm_catalog::CatalogFetchOutcome::Body {
            text: CATALOG_FIXTURE.to_string(),
            etag: Some("\"v1\"".to_string()),
            last_modified: None,
        })
    }

    fn make_ctx_with_catalog(
        fetcher: Arc<QueuedCatalogFetcher>,
    ) -> (Arc<ApiContext>, Arc<QueuedCatalogFetcher>) {
        let service = wf_llm_catalog::LiteLlmCatalogService::with_fetcher(
            wf_llm_catalog::CatalogConfig::default(),
            fetcher.clone(),
        );
        let ctx = ApiContext::new(
            wf_storage::context::StorageContext::new_memory(),
            Arc::new(wf_resource::registry::ResourceRegistries::new()),
        )
        .with_litellm_catalog(Arc::new(service));
        (Arc::new(ctx), fetcher)
    }

    async fn send_post(ctx: Arc<ApiContext>, uri: &str) -> Response {
        crate::router::api_router(ctx)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .body(AxBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn catalog_refresh_endpoint_reports_outcomes_and_keeps_snapshot_on_failure() {
        let fetcher = QueuedCatalogFetcher::new(vec![
            catalog_body(),
            Err("network down".to_string()),
            Ok(wf_llm_catalog::CatalogFetchOutcome::NotModified),
        ]);
        let (ctx, fetcher) = make_ctx_with_catalog(fetcher);

        let refreshed = send_post(ctx.clone(), "/api/v1/llm/catalog/refresh").await;
        assert_eq!(refreshed.status(), StatusCode::OK, "refresh success");
        let body = json_body(refreshed).await;
        assert_eq!(body["data"]["outcome"], "updated");
        assert_eq!(body["data"]["retained_count"], 1);

        let status = send(ctx.clone(), "/api/v1/llm/catalog").await;
        let body = json_body(status).await;
        assert_eq!(body["data"]["available"], true);
        assert_eq!(body["data"]["retained_count"], 1);

        let failed = send_post(ctx.clone(), "/api/v1/llm/catalog/refresh").await;
        assert_eq!(
            failed.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "failed refresh surfaces"
        );
        let status = send(ctx.clone(), "/api/v1/llm/catalog").await;
        let body = json_body(status).await;
        assert_eq!(body["data"]["available"], true, "old snapshot kept");
        assert!(body["data"]["last_error"]
            .as_str()
            .unwrap_or_default()
            .contains("network down"));

        let unchanged = send_post(ctx.clone(), "/api/v1/llm/catalog/refresh").await;
        assert_eq!(unchanged.status(), StatusCode::OK, "unchanged refresh");
        let body = json_body(unchanged).await;
        assert_eq!(body["data"]["outcome"], "unchanged");
        assert_eq!(body["data"]["retained_count"], 1);
        assert_eq!(fetcher.calls(), 3);
    }

    fn catalog_provider_definition(
        id: &str,
        namespace: &str,
    ) -> wf_types::llm::LlmProviderDefinition {
        wf_types::llm::LlmProviderDefinition {
            id: id.to_string(),
            name: None,
            description: None,
            base_url: None,
            default_headers: None,
            format: wf_types::llm::LlmFormat::OpenaiChat,
            model_discovery: None,
            api_version: None,
            metadata: Some(
                [("litellm_provider".to_string(), serde_json::json!(namespace))]
                    .into_iter()
                    .collect(),
            ),
            proxy: None,
            no_proxy: None,
            rate_limit: None,
            auth: None,
            compat: None,
            identity: None,
            transport: None,
            ws: None,
            env: None,
        }
    }

    #[tokio::test]
    async fn provider_models_fallback_to_catalog_without_catalog_refresh() {
        let fetcher = QueuedCatalogFetcher::new(vec![catalog_body()]);
        let (ctx, fetcher) = make_ctx_with_catalog(fetcher);
        let loaded = send_post(ctx.clone(), "/api/v1/llm/catalog/refresh").await;
        assert_eq!(loaded.status(), StatusCode::OK);
        assert_eq!(fetcher.calls(), 1);

        ctx.llm_gateway
            .register_provider_definition(catalog_provider_definition("custom-openai", "openai"))
            .expect("provider registered");

        let response = send(
            ctx.clone(),
            "/api/v1/llm/providers/custom-openai/models?refresh=true",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK, "fallback listing");
        let body = json_body(response).await;
        let models = body["data"].as_array().expect("models array");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0]["id"], "gpt-4o");
        assert_eq!(models[0]["context_window_size"], 128000);
        // The listing refresh flag only bypasses provider discovery cache.
        assert_eq!(fetcher.calls(), 1);
    }

    #[tokio::test]
    async fn llm_generate_rejects_empty_request() {
        let ctx = make_ctx();
        let response = crate::router::api_router(ctx)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/llm/generate")
                    .header("content-type", "application/json")
                    .body(AxBody::from(
                        serde_json::to_vec(&serde_json::json!({
                            "profile_id": "p1",
                            "messages": []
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
    async fn script_execute_rejects_empty_name() {
        let ctx = make_ctx();
        let response = crate::router::api_router(ctx)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/scripts/execute")
                    .header("content-type", "application/json")
                    .body(AxBody::from(
                        serde_json::to_vec(&serde_json::json!({"name": ""})).unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
pub mod scripts;
pub mod tools;
