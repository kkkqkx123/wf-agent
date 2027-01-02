//! Agent definition surface: CRUD, import/export, publish, validate,
//! clone, versions and rollback. Handlers are thin transport adapters over
//! the `wf_api::template::template_library` agent surface; the persisted
//! form is the agent definition, the registry holds the composed view.

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};

use crate::api::definition::write_guard::require_write_guard;
use crate::api::system::dependencies::PromoteReportDoc;
use crate::envelope::{error_response, ok};
use crate::extract::{IdPath, IdVersionPath};
use crate::router::ApiState;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route(
            "/agent-definitions",
            get(handle_list_agent_templates).post(handle_register_agent_template),
        )
        .route(
            "/agent-definitions/{id}/export",
            get(handle_export_agent_template),
        )
        .route(
            "/agent-definitions/{id}",
            get(handle_get_agent_template)
                .put(handle_update_agent_template)
                .delete(handle_delete_agent_template),
        )
        .route(
            "/agent-definitions/{id}/versions",
            get(handle_list_agent_template_versions).post(handle_save_agent_template_version),
        )
        .route(
            "/agent-definitions/{id}/versions/{version}",
            get(handle_get_agent_template_version).delete(handle_delete_agent_template_version),
        )
        .route(
            "/agent-definitions/{id}/versions/increment",
            post(handle_increment_agent_template_version),
        )
        .route(
            "/agent-definitions/{id}/versions/prune",
            post(handle_prune_agent_template_versions),
        )
        .route(
            "/agent-definitions/{id}/rollback",
            post(handle_rollback_agent_template),
        )
        .route(
            "/agent-definitions/{id}/publish",
            post(handle_publish_agent_template),
        )
        .route(
            "/agent-definitions/{id}/unpublish",
            post(handle_unpublish_agent_template),
        )
        .route(
            "/agent-definitions/{id}/validate",
            post(handle_validate_agent_template),
        )
}

// ── agent definitions ─────────────────────────────────────────────
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct RegistryListQuery {
    /// Page limit; absent returns the full filtered list.
    limit: Option<u64>,
    /// Page offset; only meaningful with `limit`.
    offset: Option<u64>,
    /// Case-insensitive substring match on the template name.
    name: Option<String>,
    category: Option<String>,
    author: Option<String>,
    /// Comma-separated tags; a template matches when it carries any of them.
    tags: Option<String>,
}

impl RegistryListQuery {
    /// Delegate to the shared template filter so fragment and library
    /// listings cannot drift apart. Attribute sources stay with the caller.
    fn to_basic_filter(&self) -> wf_api::template::BasicTemplateFilter {
        wf_api::template::BasicTemplateFilter::from_query(
            self.name.clone(),
            self.category.clone(),
            self.tags.as_deref(),
            self.author.clone(),
        )
    }

    fn matches(
        &self,
        name: &str,
        category: Option<&str>,
        tags: Option<&[String]>,
        author: Option<&str>,
    ) -> bool {
        self.to_basic_filter().matches(name, category, tags, author)
    }
}

fn page_registry<T: Clone>(items: Vec<T>, limit: Option<u64>, offset: Option<u64>) -> Vec<T> {
    match (limit, offset) {
        (None, _) => items,
        (Some(limit), offset) => {
            let start = offset.unwrap_or(0) as usize;
            items.into_iter().skip(start).take(limit as usize).collect()
        }
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct LibraryExportQuery {
    download: Option<bool>,
}

#[derive(serde::Deserialize, utoipa::ToSchema)]
pub(crate) struct SaveAgentTemplateVersionBody {
    version: String,
    #[schema(value_type = Object)]
    definition: wf_api::AgentDefinition,
}

#[derive(serde::Deserialize, utoipa::ToSchema)]
pub(crate) struct RollbackAgentTemplateBody {
    version: String,
}

#[utoipa::path(
    get,
    path = "/api/v1/agent-definitions",
    tag = "agent",
    params(RegistryListQuery),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_agent_templates(
    State(state): State<ApiState>,
    Query(query): Query<RegistryListQuery>,
) -> impl IntoResponse {
    match wf_api::template::template_library::list_agent_templates(&state.ctx) {
        Ok(templates) => {
            let filtered = templates
                .into_iter()
                .filter(|t| {
                    let category = t.template_category.as_deref().or_else(|| {
                        t.definition
                            .metadata
                            .as_ref()
                            .and_then(|m| m.category.as_deref())
                    });
                    let tags = t
                        .template_tags
                        .as_ref()
                        .or_else(|| t.definition.metadata.as_ref().and_then(|m| m.tags.as_ref()));
                    let author = t
                        .definition
                        .metadata
                        .as_ref()
                        .and_then(|m| m.author.as_deref());
                    query.matches(&t.name, category, tags.map(|v| v.as_slice()), author)
                })
                .collect();
            ok(page_registry(filtered, query.limit, query.offset)).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/agent-definitions/{id}",
    tag = "agent",
    params(IdPath),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_agent_template(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::template::template_library::get_agent_template(&state.ctx, &path.id) {
        Ok(template) => ok(template).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/agent-definitions",
    tag = "agent",
    request_body = serde_json::Value,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<PromoteReportDoc>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_register_agent_template(
    State(state): State<ApiState>,
    Json(template): Json<wf_api::AgentTemplate>,
) -> impl IntoResponse {
    match wf_api::template::template_library::register_agent_template(&state.ctx, &template).await {
        Ok(report) => ok(PromoteReportDoc::from(report)).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    put,
    path = "/api/v1/agent-definitions/{id}",
    tag = "agent",
    params(IdPath),
    request_body = serde_json::Value,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<PromoteReportDoc>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_update_agent_template(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
    Json(mut template): Json<wf_api::AgentTemplate>,
) -> impl IntoResponse {
    let (_, expected_revision) = match require_write_guard(&state, &headers, "agent", &path.id).await {
        Ok(guard) => guard,
        Err(response) => return response,
    };
    template.id = wf_api::Id::from(path.id.clone());
    template.definition.revision = expected_revision;
    match wf_api::template::template_library::replace_agent_template(&state.ctx, &template).await {
        Ok(report) => ok(PromoteReportDoc::from(report)).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/agent-definitions/{id}",
    tag = "agent",
    params(IdPath),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_agent_template(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "agent", &path.id).await {
        return response;
    }
    match wf_api::template::template_library::delete_agent_template(&state.ctx, &path.id).await {
        Ok(()) => ok(()).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/agent-definitions/{id}/export",
    tag = "agent",
    params(IdPath, LibraryExportQuery),
    responses((status = 200, description = "Exported agent template file download", body = String, content_type = "application/json"), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_export_agent_template(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    Query(query): Query<LibraryExportQuery>,
) -> impl IntoResponse {
    match wf_api::template::template_library::get_agent_template(&state.ctx, &path.id) {
        Ok(template) => {
            if query.download.unwrap_or(false) {
                match serde_json::to_string_pretty(&template) {
                    Ok(json) => crate::envelope::download(
                        &json,
                        "application/json",
                        &format!("agent-template-{}.json", path.id),
                    )
                    .into_response(),
                    Err(e) => error_response(wf_api::ApiError::from(e)),
                }
            } else {
                ok(template).into_response()
            }
        }
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/agent-definitions/{id}/versions",
    tag = "agent",
    params(IdPath),
    responses((status = 200, description = "Agent definition version list", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_agent_template_versions(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::template::template_library::list_agent_template_versions(&state.ctx, &path.id)
        .await
    {
        Ok(versions) => ok(versions).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/agent-definitions/{id}/versions/{version}",
    tag = "agent",
    params(IdVersionPath),
    responses((status = 200, description = "Agent definition version detail", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_agent_template_version(
    State(state): State<ApiState>,
    Path(path): Path<IdVersionPath>,
) -> impl IntoResponse {
    match wf_api::template::template_library::get_agent_template_version(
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

#[utoipa::path(
    post,
    path = "/api/v1/agent-definitions/{id}/versions",
    tag = "agent",
    params(IdPath),
    request_body = SaveAgentTemplateVersionBody,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_save_agent_template_version(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
    Json(body): Json<SaveAgentTemplateVersionBody>,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "agent", &path.id).await {
        return response;
    }
    match wf_api::template::template_library::save_agent_template_version(
        &state.ctx,
        &path.id,
        &body.version,
        &body.definition,
    )
    .await
    {
        Ok(()) => ok(body.version).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/agent-definitions/{id}/rollback",
    tag = "agent",
    params(IdPath),
    request_body = RollbackAgentTemplateBody,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_rollback_agent_template(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
    Json(body): Json<RollbackAgentTemplateBody>,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "agent", &path.id).await {
        return response;
    }
    match wf_api::template::template_library::rollback_agent_template(
        &state.ctx,
        &path.id,
        &body.version,
    )
    .await
    {
        Ok(()) => ok(()).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/agent-definitions/{id}/versions/{version}",
    tag = "agent",
    params(IdVersionPath),
    responses((status = 200, description = "Agent template version deleted", body = crate::envelope::ApiEnvelope<bool>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_agent_template_version(
    State(state): State<ApiState>,
    Path(path): Path<IdVersionPath>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "agent", &path.id).await {
        return response;
    }
    match wf_api::template::template_library::delete_agent_template_version(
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

#[utoipa::path(
    post,
    path = "/api/v1/agent-definitions/{id}/publish",
    tag = "agent",
    params(IdPath),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<String>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_publish_agent_template(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "agent", &path.id).await {
        return response;
    }
    match wf_api::template::template_library::publish_agent_template(&state.ctx, &path.id).await {
        Ok(()) => ok(path.id).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/agent-definitions/{id}/unpublish",
    tag = "agent",
    params(IdPath),
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<String>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_unpublish_agent_template(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "agent", &path.id).await {
        return response;
    }
    match wf_api::template::template_library::unpublish_agent_template(&state.ctx, &path.id).await {
        Ok(()) => ok(path.id).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/agent-definitions/{id}/validate",
    tag = "agent",
    params(IdPath),
    responses((status = 200, description = "Validation warnings (empty when valid)", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 400, description = "Invalid template", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_validate_agent_template(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
) -> impl IntoResponse {
    let template =
        match wf_api::template::template_library::get_agent_template(&state.ctx, &path.id) {
            Ok(template) => template,
            Err(e) => return error_response(e),
        };
    match wf_api::template::template_library::validate_agent_template_definition(
        &state.ctx, &template,
    )
    .await
    {
        Ok(warnings) => ok(warnings).into_response(),
        Err(e) => error_response(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(value: serde_json::Value) -> RegistryListQuery {
        serde_json::from_value(value).expect("registry query")
    }

    #[test]
    fn registry_pagination_ignores_offset_without_a_limit() {
        let items = vec![1, 2, 3, 4];
        assert_eq!(page_registry(items.clone(), None, Some(2)), items);
        assert_eq!(page_registry(items.clone(), Some(2), Some(1)), vec![2, 3]);
        assert_eq!(
            page_registry(items.clone(), Some(2), Some(9)),
            Vec::<i32>::new()
        );
        assert_eq!(page_registry(items, Some(0), None), Vec::<i32>::new());
    }

    #[test]
    fn registry_query_delegates_filter_attributes() {
        let filter = query(serde_json::json!({
            "name": " coder ",
            "category": "dev",
            "tags": "rust,agent",
            "author": "team"
        }));
        assert!(filter.matches(
            "Coder Agent",
            Some("dev"),
            Some(&["agent".to_string()]),
            Some("team")
        ));
        assert!(!filter.matches(
            "Coder Agent",
            Some("other"),
            Some(&["agent".to_string()]),
            Some("team")
        ));
        assert!(!filter.matches(
            "Writer",
            Some("dev"),
            Some(&["agent".to_string()]),
            Some("team")
        ));
    }
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct IncrementAgentTemplateVersionBody {
    #[schema(value_type = Object)]
    definition: wf_api::AgentDefinition,
    #[serde(default)]
    keep_original: bool,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct IncrementAgentTemplateVersionQuery {
    level: Option<String>,
}

/// Versioned update through `wf_api::template::template_library`:
/// optionally preserves the current definition, bumps its business
/// version by the requested level, and saves the updated definition.
#[utoipa::path(
    post,
    path = "/api/v1/agent-definitions/{id}/versions/increment",
    tag = "agent",
    params(IdPath, IncrementAgentTemplateVersionQuery),
    request_body = IncrementAgentTemplateVersionBody,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 404, description = "Not found", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_increment_agent_template_version(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
    Query(query): Query<IncrementAgentTemplateVersionQuery>,
    Json(body): Json<IncrementAgentTemplateVersionBody>,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "agent", &path.id).await {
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
    match wf_api::template::template_library::create_agent_template_versioned_update(
        &state.ctx,
        &path.id,
        strategy,
        &body.definition,
        body.keep_original,
    )
    .await
    {
        Ok(version) => ok(version).into_response(),
        Err(e) => error_response(e),
    }
}

/// Prune agent definition snapshots under a retention policy.
/// Protected snapshots (current formal version, pinned execution
/// records, newest of each kind) always survive; the response lists
/// exactly the labels that were deleted.
#[utoipa::path(
    post,
    path = "/api/v1/agent-definitions/{id}/versions/prune",
    operation_id = "post_agent_definitions_id_versions_prune",
    tag = "agent",
    params(IdPath),
    request_body = wf_types::SnapshotPrunePolicy,
    responses((status = 200, description = "Deleted snapshot labels", body = crate::envelope::ApiEnvelope<serde_json::Value>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_prune_agent_template_versions(
    State(state): State<ApiState>,
    Path(path): Path<IdPath>,
    headers: HeaderMap,
    Json(policy): Json<wf_types::SnapshotPrunePolicy>,
) -> impl IntoResponse {
    if let Err(response) = require_write_guard(&state, &headers, "agent", &path.id).await {
        return response;
    }
    match wf_api::definition::draft::prune_definition_versions(
        &state.ctx,
        wf_api::definition::draft::DefinitionKind::Agent,
        &path.id,
        &policy,
    )
    .await
    {
        Ok(deleted) => ok(deleted).into_response(),
        Err(e) => error_response(e),
    }
}
