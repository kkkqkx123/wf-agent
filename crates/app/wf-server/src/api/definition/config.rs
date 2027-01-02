//! Portable definition config export, preview, and import HTTP surface.

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use wf_api::definition::config::{
    ConfigSource, DefinitionConfigEnvelope, ImportConfigRequest, ImportMode, ImportPreview,
    ImportResult,
};

use crate::api::definition::write_guard::require_lease;
use crate::envelope::{err, error_response, ok, InvalidParams};
use crate::router::ApiState;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/definitions/{kind}/{id}/export", axum::routing::get(handle_export_config))
        .route("/definitions/import/preview", post(handle_preview_import))
        .route("/definitions/import", post(handle_import))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ExportConfigQuery {
    /// `formal` (default) or `draft`.
    source: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConfigEnvelopeDoc {
    api_version: String,
    kind: String,
    id: String,
    source: String,
    base_revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    draft_revision: Option<u64>,
    #[schema(value_type = Object)]
    spec: serde_json::Value,
}

impl From<DefinitionConfigEnvelope> for ConfigEnvelopeDoc {
    fn from(value: DefinitionConfigEnvelope) -> Self {
        Self {
            api_version: value.api_version,
            kind: value.kind,
            id: value.id,
            source: value.source.as_str().to_string(),
            base_revision: value.base_revision,
            draft_revision: value.draft_revision,
            spec: value.spec,
        }
    }
}

impl TryFrom<ConfigEnvelopeDoc> for DefinitionConfigEnvelope {
    type Error = String;

    fn try_from(value: ConfigEnvelopeDoc) -> Result<Self, Self::Error> {
        let source = match value.source.as_str() {
            "formal" => ConfigSource::Formal,
            "draft" => ConfigSource::Draft,
            other => return Err(format!("unsupported source '{other}'")),
        };
        Ok(Self {
            api_version: value.api_version,
            kind: value.kind,
            id: value.id,
            source,
            base_revision: value.base_revision,
            draft_revision: value.draft_revision,
            spec: value.spec,
        })
    }
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub(crate) struct ImportConfigRequestDoc {
    envelope: ConfigEnvelopeDoc,
    mode: String,
    #[serde(default, alias = "targetId")]
    target_id: Option<String>,
}

fn parse_import_mode(raw: &str) -> Result<ImportMode, String> {
    match raw {
        "create" => Ok(ImportMode::Create),
        "draft" => Ok(ImportMode::Draft),
        other => Err(format!(
            "unsupported import mode '{other}'; expected 'create' or 'draft'"
        )),
    }
}

impl TryFrom<ImportConfigRequestDoc> for ImportConfigRequest {
    type Error = String;

    fn try_from(value: ImportConfigRequestDoc) -> Result<Self, Self::Error> {
        Ok(Self {
            envelope: value.envelope.try_into()?,
            mode: parse_import_mode(&value.mode)?,
            target_id: value.target_id,
        })
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct ImportPreviewDoc {
    kind: String,
    source_id: String,
    target_id: String,
    name: String,
    exists: bool,
    mode: String,
    can_apply: bool,
    errors: Vec<String>,
    warnings: Vec<String>,
    conflict: Option<String>,
    base_revision: u64,
    current_revision: u64,
    draft_revision: Option<u64>,
    current_draft_revision: Option<u64>,
    #[schema(value_type = Option<Object>)]
    impact: Option<serde_json::Value>,
}

impl From<ImportPreview> for ImportPreviewDoc {
    fn from(value: ImportPreview) -> Self {
        Self {
            kind: value.kind,
            source_id: value.source_id,
            target_id: value.target_id,
            name: value.name,
            exists: value.exists,
            mode: value.mode.as_str().to_string(),
            can_apply: value.can_apply,
            errors: value.errors,
            warnings: value.warnings,
            conflict: value.conflict,
            base_revision: value.base_revision,
            current_revision: value.current_revision,
            draft_revision: value.draft_revision,
            current_draft_revision: value.current_draft_revision,
            impact: value.impact,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct ImportResultDoc {
    kind: String,
    resource_id: String,
    source_id: String,
    mode: String,
    draft_revision: Option<u64>,
    warnings: Vec<String>,
    #[schema(value_type = Option<Object>)]
    impact: Option<serde_json::Value>,
}

impl From<ImportResult> for ImportResultDoc {
    fn from(value: ImportResult) -> Self {
        Self {
            kind: value.kind,
            resource_id: value.resource_id,
            source_id: value.source_id,
            mode: value.mode.as_str().to_string(),
            draft_revision: value.draft_revision,
            warnings: value.warnings,
            impact: value.impact,
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/definitions/{kind}/{id}/export",
    operation_id = "export_definition_config",
    tag = "definition",
    params(
        ("kind" = String, Path, description = "Definition kind: workflow, agent, node, or trigger"),
        ("id" = String, Path, description = "Definition id, or draft id when source=draft"),
        ExportConfigQuery
    ),
    responses(
        (status = 200, description = "Portable config envelope", body = crate::envelope::ApiEnvelope<ConfigEnvelopeDoc>),
        (status = 400, description = "Invalid kind or source", body = crate::envelope::ErrorResponse),
        (status = 404, description = "Definition or draft not found", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_export_config(
    State(state): State<ApiState>,
    Path(path): Path<DefinitionConfigPath>,
    Query(query): Query<ExportConfigQuery>,
) -> impl IntoResponse {
    let source = match query.source.as_deref() {
        None | Some("formal") => ConfigSource::Formal,
        Some("draft") => ConfigSource::Draft,
        Some(other) => {
            return err(InvalidParams::validation(format!(
                "unsupported source '{other}'; expected 'formal' or 'draft'"
            )))
            .into_response();
        }
    };
    match wf_api::definition::config::export_definition_config(
        &state.ctx,
        &path.kind,
        &path.id,
        source,
    )
    .await
    {
        Ok(envelope) => ok(ConfigEnvelopeDoc::from(envelope)).into_response(),
        Err(error) => error_response(error),
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Path)]
pub(crate) struct DefinitionConfigPath {
    kind: String,
    id: String,
}

#[utoipa::path(
    post,
    path = "/api/v1/definitions/import/preview",
    operation_id = "preview_definition_config_import",
    tag = "definition",
    request_body = ImportConfigRequestDoc,
    responses(
        (status = 200, description = "Read-only import preview", body = crate::envelope::ApiEnvelope<ImportPreviewDoc>),
        (status = 400, description = "Invalid config request", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_preview_import(
    State(state): State<ApiState>,
    Json(body): Json<ImportConfigRequestDoc>,
) -> impl IntoResponse {
    let request: ImportConfigRequest = match body.try_into() {
        Ok(request) => request,
        Err(message) => return err(InvalidParams::validation(message)).into_response(),
    };
    match wf_api::definition::config::preview_import_config(&state.ctx, &request).await {
        Ok(preview) => ok(ImportPreviewDoc::from(preview)).into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/definitions/import",
    operation_id = "import_definition_config",
    tag = "definition",
    request_body = ImportConfigRequestDoc,
    responses(
        (status = 200, description = "Imported definition or draft", body = crate::envelope::ApiEnvelope<ImportResultDoc>),
        (status = 400, description = "Invalid config", body = crate::envelope::ErrorResponse),
        (status = 409, description = "Id, revision, or lease conflict", body = crate::envelope::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_import(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<ImportConfigRequestDoc>,
) -> impl IntoResponse {
    let request: ImportConfigRequest = match body.try_into() {
        Ok(request) => request,
        Err(message) => return err(InvalidParams::validation(message)).into_response(),
    };
    if request.mode == ImportMode::Draft {
        let kind = request.envelope.kind.as_str();
        if let Err(response) = require_lease(&state, &headers, kind, &request.envelope.id) {
            return response;
        }
    }
    match wf_api::definition::config::import_definition_config(&state.ctx, &request).await {
        Ok(result) => ok(ImportResultDoc::from(result)).into_response(),
        Err(error) => error_response(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_doc_round_trips_camel_case() {
        let value = serde_json::json!({
            "apiVersion": "wf.resource/v1",
            "kind": "workflow",
            "id": "wf-1",
            "source": "formal",
            "baseRevision": 2,
            "spec": {"id": "wf-1", "name": "Demo"}
        });
        let doc: ConfigEnvelopeDoc = serde_json::from_value(value).expect("doc");
        assert_eq!(doc.base_revision, 2);
        let envelope: DefinitionConfigEnvelope = doc.try_into().expect("envelope");
        assert_eq!(envelope.api_version, "wf.resource/v1");
    }
}
