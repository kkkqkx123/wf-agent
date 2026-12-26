use axum::extract::{Extension, Query, State};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use serde::Deserialize;
use utoipa::IntoParams;

use crate::directory::{scope_dir_string, DirectoryScope};
use crate::envelope::{error_response, ok};
use crate::router::ApiState;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/workspace/sessions", get(handle_workspace_sessions))
        .route("/workspace/locks", get(handle_workspace_locks))
        .route("/workspace/conflicts", get(handle_workspace_conflicts))
}

#[derive(Deserialize, Default, IntoParams)]
#[into_params(parameter_in = Query)]
struct WorkspaceQuery {
    /// Explicit workspace root; absent falls back to the request directory
    /// scope and then the process coordinator workspace.
    #[serde(default)]
    root: Option<String>,
}

fn resolve_root(scope: &Option<DirectoryScope>, query: &WorkspaceQuery) -> Option<String> {
    query.root.clone().or_else(|| scope_dir_string(scope))
}

#[utoipa::path(
    get,
    path = "/api/v1/workspace/sessions",
    tag = "workspace",
    params(WorkspaceQuery),
    responses(
        (status = 200, description = "Active and recent workspace sessions", body = serde_json::Value),
        (status = 400, description = "Workspace coordination unavailable", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
async fn handle_workspace_sessions(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<WorkspaceQuery>,
) -> impl IntoResponse {
    let root = resolve_root(&scope, &query);
    match wf_api::workspace::workspace_overview(&state.ctx, root.as_deref()) {
        Ok(overview) => ok(serde_json::json!({
            "workspace_root": overview.workspace_root,
            "sessions": overview.sessions,
        }))
        .into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/workspace/locks",
    tag = "workspace",
    params(WorkspaceQuery),
    responses(
        (status = 200, description = "Current resource lock holders and waiters", body = serde_json::Value),
        (status = 400, description = "Workspace coordination unavailable", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
async fn handle_workspace_locks(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<WorkspaceQuery>,
) -> impl IntoResponse {
    let root = resolve_root(&scope, &query);
    match wf_api::workspace::workspace_overview(&state.ctx, root.as_deref()) {
        Ok(overview) => ok(serde_json::json!({
            "workspace_root": overview.workspace_root,
            "locks": overview.locks,
        }))
        .into_response(),
        Err(error) => error_response(error),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/workspace/conflicts",
    tag = "workspace",
    params(WorkspaceQuery),
    responses(
        (status = 200, description = "Recent file conflict notices", body = serde_json::Value),
        (status = 400, description = "Workspace coordination unavailable", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
async fn handle_workspace_conflicts(
    State(state): State<ApiState>,
    Extension(scope): Extension<Option<DirectoryScope>>,
    Query(query): Query<WorkspaceQuery>,
) -> impl IntoResponse {
    let root = resolve_root(&scope, &query);
    match wf_api::workspace::workspace_overview(&state.ctx, root.as_deref()) {
        Ok(overview) => ok(serde_json::json!({
            "workspace_root": overview.workspace_root,
            "conflicts": overview.conflicts,
        }))
        .into_response(),
        Err(error) => error_response(error),
    }
}
