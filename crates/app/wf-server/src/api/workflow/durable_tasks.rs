//! Durable task subface: name registration and placeholder graph
//! expansion. Kept apart from definition CRUD because registration is a
//! process-local declaration, not a definition write.

use axum::extract::{Path, State};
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
            "/workflows/durable-tasks",
            get(handle_list_durable_tasks).post(handle_register_durable_task),
        )
        .route(
            "/workflows/durable-tasks/{name}/graph",
            post(handle_durable_task_graph),
        )
}

/// One registered durable task.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct DurableTaskDoc {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}

impl From<wf_api::workflow::durable::DurableTaskEntry> for DurableTaskDoc {
    fn from(entry: wf_api::workflow::durable::DurableTaskEntry) -> Self {
        Self {
            name: entry.name,
            description: entry.description,
        }
    }
}

/// Registration request. The declaration carries no executable body:
/// execution still runs through the graph and the checkpoint channel.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub(crate) struct RegisterDurableTaskBody {
    /// Task name referenced by a variable node's `durable_task` config.
    pub(crate) name: String,
    /// Free-text note shown in listings.
    #[serde(default)]
    pub(crate) description: Option<String>,
}

/// Graph expansion request. `dry_run` expands and validates without
/// storing.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub(crate) struct DurableTaskGraphBody {
    /// Target workflow id; generated when absent.
    #[serde(default)]
    pub(crate) workflow_id: Option<String>,
    /// Validate only, without storing the workflow.
    #[serde(default)]
    pub(crate) dry_run: bool,
}

/// Task graph outcome: what was expanded and whether it was stored.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct DurableTaskGraphDoc {
    workflow_id: String,
    task: String,
    node_id: String,
    node_count: usize,
    edge_count: usize,
    saved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    warnings: Option<Vec<String>>,
}

impl From<wf_api::workflow::durable::DurableTaskGraphOutcome> for DurableTaskGraphDoc {
    fn from(outcome: wf_api::workflow::durable::DurableTaskGraphOutcome) -> Self {
        Self {
            workflow_id: outcome.workflow_id,
            task: outcome.task,
            node_id: outcome.node_id,
            node_count: outcome.node_count,
            edge_count: outcome.edge_count,
            saved: outcome.saved,
            warnings: outcome.warnings,
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/workflows/durable-tasks",
    tag = "workflow",
    responses((status = 200, description = "Registered durable tasks, sorted by name", body = crate::envelope::ApiEnvelope<Vec<DurableTaskDoc>>), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_durable_tasks(State(state): State<ApiState>) -> impl IntoResponse {
    let tasks = wf_api::workflow::durable::list_durable_tasks(&state.ctx)
        .into_iter()
        .map(DurableTaskDoc::from)
        .collect::<Vec<_>>();
    ok(tasks).into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/workflows/durable-tasks",
    tag = "workflow",
    request_body = RegisterDurableTaskBody,
    responses((status = 200, description = "Registered task; re-registering refreshes the description", body = crate::envelope::ApiEnvelope<DurableTaskDoc>), (status = 400, description = "Invalid task name", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_register_durable_task(
    State(state): State<ApiState>,
    Json(body): Json<RegisterDurableTaskBody>,
) -> impl IntoResponse {
    match wf_api::workflow::durable::register_durable_task(&state.ctx, &body.name, body.description)
    {
        Ok(entry) => ok(DurableTaskDoc::from(entry)).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/workflows/durable-tasks/{name}/graph",
    tag = "workflow",
    params(("name" = String, Path, description = "Registered task name")),
    request_body = DurableTaskGraphBody,
    responses((status = 200, description = "Task placeholder graph; stored as an ordinary workflow unless dry_run was requested", body = crate::envelope::ApiEnvelope<DurableTaskGraphDoc>), (status = 404, description = "Task name is not registered", body = crate::envelope::ErrorResponse), (status = 409, description = "Workflow id already exists", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_durable_task_graph(
    State(state): State<ApiState>,
    Path(name): Path<String>,
    Json(body): Json<DurableTaskGraphBody>,
) -> impl IntoResponse {
    let result = if body.dry_run {
        wf_api::workflow::durable::preview_durable_task(
            &state.ctx,
            &name,
            body.workflow_id.as_deref(),
        )
        .await
    } else {
        wf_api::workflow::durable::create_durable_task_workflow(
            &state.ctx,
            &name,
            body.workflow_id.as_deref(),
        )
        .await
    };
    match result {
        Ok(outcome) => ok(DurableTaskGraphDoc::from(outcome)).into_response(),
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
        Arc::new(ApiContext::new(
            wf_storage::context::StorageContext::new_memory(),
            Arc::new(wf_resource::registry::ResourceRegistries::new()),
        ))
    }

    async fn body_json(response: axum::response::Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn post_json(uri: &str, body: serde_json::Value) -> Request<AxBody> {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json")
            .body(AxBody::from(serde_json::to_vec(&body).unwrap()))
            .unwrap()
    }

    #[tokio::test]
    async fn register_list_and_expand_round_trip() {
        let ctx = make_ctx();

        let registered = crate::router::api_router(ctx.clone())
            .oneshot(post_json(
                "/api/v1/workflows/durable-tasks",
                serde_json::json!({"name": "billing", "description": "nightly billing"}),
            ))
            .await
            .unwrap();
        assert_eq!(registered.status(), axum::http::StatusCode::OK);
        let value = body_json(registered).await;
        assert_eq!(value["data"]["name"], "billing");

        let listed = crate::router::api_router(ctx.clone())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/workflows/durable-tasks")
                    .body(AxBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(listed.status(), axum::http::StatusCode::OK);
        let value = body_json(listed).await;
        assert_eq!(value["data"].as_array().unwrap().len(), 1);
        assert_eq!(value["data"][0]["name"], "billing");

        let dry_run = crate::router::api_router(ctx.clone())
            .oneshot(post_json(
                "/api/v1/workflows/durable-tasks/billing/graph",
                serde_json::json!({"dry_run": true}),
            ))
            .await
            .unwrap();
        assert_eq!(dry_run.status(), axum::http::StatusCode::OK);
        let value = body_json(dry_run).await;
        assert_eq!(value["data"]["saved"], false);
        assert_eq!(value["data"]["node_count"], 3);

        let created = crate::router::api_router(ctx.clone())
            .oneshot(post_json(
                "/api/v1/workflows/durable-tasks/billing/graph",
                serde_json::json!({"workflow_id": "wf-task"}),
            ))
            .await
            .unwrap();
        assert_eq!(created.status(), axum::http::StatusCode::OK);
        let value = body_json(created).await;
        assert_eq!(value["data"]["saved"], true);

        let stored = crate::router::api_router(ctx.clone())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/workflows/wf-task")
                    .body(AxBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(stored.status(), axum::http::StatusCode::OK);
    }

    #[tokio::test]
    async fn unregistered_task_graph_is_rejected() {
        let ctx = make_ctx();
        let response = crate::router::api_router(ctx)
            .oneshot(post_json(
                "/api/v1/workflows/durable-tasks/ghost/graph",
                serde_json::json!({}),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn invalid_task_name_is_rejected() {
        let ctx = make_ctx();
        let response = crate::router::api_router(ctx)
            .oneshot(post_json(
                "/api/v1/workflows/durable-tasks",
                serde_json::json!({"name": "not a name"}),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
    }
}
