//! Integration status surface: one read-only report over all external
//! integrations.
//!
//! The report is assembled by `wf-api` from cached live state, so the read
//! path never probes, never mutates a breaker and never makes an outbound
//! call. Frontend, CLI and TUI consume this single endpoint instead of
//! recombining `/health` and the code-context diagnostic.

use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;

use crate::envelope::ok;
use crate::router::ApiState;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new().route("/system/integrations", get(handle_integrations))
}

#[utoipa::path(
    get,
    path = "/api/v1/system/integrations",
    tag = "system",
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_integrations(State(state): State<ApiState>) -> impl IntoResponse {
    let report = wf_api::infra::integrations::integration_status(&state.ctx).await;
    ok(serde_json::json!(report))
}
