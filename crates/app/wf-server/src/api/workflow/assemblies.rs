//! Workflow assembly subface: prebuilt assembles expanded into ordinary
//! workflows. Kept apart from definition CRUD because the entry is a
//! template expansion, not a definition write.

use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::Json;
use axum::Router;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::envelope::{error_response, ok};
use crate::router::ApiState;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route(
            "/workflows/assemblies/flavors",
            get(handle_assembly_flavors),
        )
        .route("/workflows/assemblies", post(handle_assemble_workflow))
}

/// One assembly flavour as listed.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct AssemblyFlavorDoc {
    flavor: String,
    /// Node composition the flavour expands to.
    composition: String,
}

/// Assembly request. `preview` expands and validates without storing.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub(crate) struct AssembleWorkflowBody {
    /// `standard`, `review` or `dev-workflow`.
    pub(crate) flavor: String,
    /// Display name of the new workflow; the flavour label applies when
    /// absent.
    #[serde(default)]
    pub(crate) name: Option<String>,
    /// Target workflow id; generated when absent.
    #[serde(default)]
    pub(crate) workflow_id: Option<String>,
    /// Expand and validate only, without storing anything.
    #[serde(default)]
    pub(crate) preview: bool,
}

/// Assembly outcome: what was expanded and whether it was stored.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct AssemblyOutcomeDoc {
    workflow_id: String,
    flavor: String,
    node_count: usize,
    edge_count: usize,
    saved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    warnings: Option<Vec<String>>,
}

impl From<wf_api::workflow::assembly::AssemblyOutcome> for AssemblyOutcomeDoc {
    fn from(outcome: wf_api::workflow::assembly::AssemblyOutcome) -> Self {
        Self {
            workflow_id: outcome.workflow_id,
            flavor: outcome.flavor,
            node_count: outcome.node_count,
            edge_count: outcome.edge_count,
            saved: outcome.saved,
            warnings: outcome.warnings,
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/workflows/assemblies/flavors",
    tag = "workflow",
    responses((status = 200, description = "Assembly flavours with their node composition", body = crate::envelope::ApiEnvelope<Vec<AssemblyFlavorDoc>>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_assembly_flavors() -> impl IntoResponse {
    let flavors = wf_api::workflow::assembly::assembly_flavors()
        .into_iter()
        .map(|flavor| AssemblyFlavorDoc {
            flavor: flavor.flavor,
            composition: flavor.composition,
        })
        .collect::<Vec<_>>();
    ok(flavors).into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/workflows/assemblies",
    tag = "workflow",
    request_body = AssembleWorkflowBody,
    responses((status = 200, description = "Expanded assembly; stored as an ordinary workflow unless preview was requested", body = crate::envelope::ApiEnvelope<AssemblyOutcomeDoc>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 409, description = "Workflow id already exists", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_assemble_workflow(
    State(state): State<ApiState>,
    Json(body): Json<AssembleWorkflowBody>,
) -> impl IntoResponse {
    let Some(flavor) = wf_api::workflow::assembly::AssemblyFlavor::parse(&body.flavor) else {
        return error_response(wf_api::ApiError::Validation(format!(
            "unknown assembly flavor: {}",
            body.flavor
        )));
    };
    let result = if body.preview {
        wf_api::workflow::assembly::preview_assembly(
            &state.ctx,
            flavor,
            body.name.as_deref(),
            body.workflow_id.as_deref(),
        )
        .await
    } else {
        wf_api::workflow::assembly::create_assembled_workflow(
            &state.ctx,
            flavor,
            body.name.as_deref(),
            body.workflow_id.as_deref(),
        )
        .await
    };
    match result {
        Ok(outcome) => ok(AssemblyOutcomeDoc::from(outcome)).into_response(),
        Err(e) => error_response(e),
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body as AxBody;
    use axum::http::Request;
    use std::sync::Arc;
    use tower::ServiceExt;
    use wf_api::ApiContext;

    fn make_ctx() -> Arc<ApiContext> {
        let ctx = Arc::new(ApiContext::new(
            wf_storage::context::StorageContext::new_memory(),
            Arc::new(wf_resource::registry::ResourceRegistries::new()),
        ));
        let profile: wf_types::llm::LlmProfile = serde_json::from_value(serde_json::json!({
            "id": "default",
            "name": "default",
            "format": "OPENAI_CHAT",
            "model": "mock-model",
        }))
        .expect("profile fixture parses");
        let _ = ctx.llm_gateway.profile_registry().register(profile);
        ctx
    }

    async fn body_json(response: axum::response::Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn assembly_preview_and_create_round_trip() {
        let ctx = make_ctx();

        let flavors = crate::router::api_router(ctx.clone())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/workflows/assemblies/flavors")
                    .body(AxBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(flavors.status(), axum::http::StatusCode::OK);
        let value = body_json(flavors).await;
        assert_eq!(value["data"].as_array().unwrap().len(), 3);

        let preview = crate::router::api_router(ctx.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/workflows/assemblies")
                    .header("content-type", "application/json")
                    .body(AxBody::from(
                        serde_json::to_vec(&serde_json::json!({
                            "flavor": "review",
                            "name": "review flow",
                            "preview": true,
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(preview.status(), axum::http::StatusCode::OK);
        let value = body_json(preview).await;
        assert_eq!(value["data"]["saved"], false);
        assert_eq!(value["data"]["node_count"], 4);

        let created = crate::router::api_router(ctx.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/workflows/assemblies")
                    .header("content-type", "application/json")
                    .body(AxBody::from(
                        serde_json::to_vec(&serde_json::json!({
                            "flavor": "standard",
                            "workflow_id": "wf-assembled",
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(created.status(), axum::http::StatusCode::OK);
        let value = body_json(created).await;
        assert_eq!(value["data"]["saved"], true);
        assert_eq!(value["data"]["workflow_id"], "wf-assembled");

        let stored = crate::router::api_router(ctx.clone())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/workflows/wf-assembled")
                    .body(AxBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(stored.status(), axum::http::StatusCode::OK);
    }

    #[tokio::test]
    async fn unknown_flavor_is_rejected() {
        let ctx = make_ctx();
        let response = crate::router::api_router(ctx)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/workflows/assemblies")
                    .header("content-type", "application/json")
                    .body(AxBody::from(
                        serde_json::to_vec(&serde_json::json!({"flavor": "multi-agent"})).unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }
}
