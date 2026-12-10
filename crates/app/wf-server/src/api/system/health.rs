//! System surface: `/`, `/health`, `/system/*`, `/api/v1/info` and
//! `/api/v1/storage/*`.

use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;

use crate::envelope::{error_response, ok};
use crate::router::{ApiState, API_VERSION};

#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct HealthView {
    ready: bool,
    #[schema(value_type = Object)]
    persistence: wf_api::PersistenceHealth,
    storage: String,
    /// Computer-use backend state, when the host wired a `[computer]` section.
    /// Absent when no section was configured; never a second probe.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Object)]
    computer: Option<serde_json::Value>,
    /// Browser-use backend state, when the host wired a `[browser]` section.
    /// Absent when no section was configured; never a second probe.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Object)]
    browser: Option<serde_json::Value>,
}

#[derive(serde::Serialize, utoipa::ToSchema)]
pub(crate) struct InfoView {
    name: &'static str,
    version: &'static str,
    #[serde(rename = "apiVersion")]
    api_version: &'static str,
    timestamp: String,
    /// Single source for image limits: mirrors the unified validation
    /// in `wf-types::message`. Frontend reads these at runtime and falls
    /// back to builtins when talking to an older server.
    max_images_per_turn: usize,
    max_image_bytes: usize,
    max_images_total_bytes: usize,
    allowed_image_media_types: Vec<String>,
    allowed_image_exts: Vec<String>,
    max_attachments_per_turn: usize,
    max_attachment_chars: usize,
    max_attachments_total_chars: usize,
}

pub(crate) fn routes() -> Router<ApiState> {
    routes_with_root(true)
}

/// Health surface without the `/` root answer. Static hosting takes the
/// root for the app shell, so the JSON root message steps aside and the
/// same discovery payload stays on `/api/v1/info`.
pub(crate) fn routes_without_root() -> Router<ApiState> {
    routes_with_root(false)
}

fn routes_with_root(with_root: bool) -> Router<ApiState> {
    let router = Router::new();
    let router = if with_root {
        router.route("/", get(handle_root))
    } else {
        router
    };
    router
        .route("/health", get(handle_health))
        .route("/api/v1/info", get(handle_info))
        .route("/api/v1/storage/diagnose", get(handle_storage_diagnose))
        .route("/api/v1/storage/health", get(handle_storage_health))
        .route("/api/v1/storage/stats", get(handle_storage_stats))
        .route("/system/diagnostics", get(handle_diagnostics))
        .route("/system/event-health", get(handle_event_health))
}

#[utoipa::path(
    get,
    path = "/",
    tag = "system",
    responses(
        (status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_root() -> impl IntoResponse {
    ok(serde_json::json!({
        "message": "Modular Agent Framework Server",
        "endpoints": {
            "health": "/health",
            "info": "/api/v1/info",
            "workflows": "/api/v1/workflows",
            "executions": "/api/v1/executions",
            "events": "/api/v1/events",
            "sse/stream (SSE)": "/api/v1/events/stream?executionId=<id>",
            "websocket (WS)": "/api/v1/ws"
        }
    }))
    .into_response()
}

#[utoipa::path(
    get,
    path = "/api/v1/info",
    tag = "system",
    responses(
        (status = 200, description = "Success", body = crate::envelope::ApiEnvelope<InfoView>),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_info() -> impl IntoResponse {
    ok(InfoView {
        name: "Modular Agent Framework Server",
        version: env!("CARGO_PKG_VERSION"),
        api_version: API_VERSION,
        timestamp: wf_api::timestamp_to_iso(wf_api::now()),
        max_images_per_turn: wf_types::message::MAX_USER_IMAGES_PER_TURN,
        max_image_bytes: wf_types::message::MAX_USER_IMAGE_BYTES,
        max_images_total_bytes: wf_types::message::MAX_USER_IMAGES_TOTAL_BYTES,
        allowed_image_media_types: wf_types::message::ALLOWED_MEDIA_TYPES
            .iter()
            .map(|item| (*item).to_string())
            .collect(),
        allowed_image_exts: wf_types::message::ALLOWED_IMAGE_EXTS
            .iter()
            .map(|item| (*item).to_string())
            .collect(),
        max_attachments_per_turn: wf_types::message::MAX_TEXT_ATTACHMENTS_PER_TURN,
        max_attachment_chars: wf_types::message::MAX_TEXT_ATTACHMENT_CHARS,
        max_attachments_total_chars: wf_types::message::MAX_TEXT_ATTACHMENTS_TOTAL_CHARS,
    })
    .into_response()
}

#[utoipa::path(
    get,
    path = "/api/v1/storage/diagnose",
    tag = "system",
    responses(
        (status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_storage_diagnose(State(state): State<ApiState>) -> impl IntoResponse {
    match wf_api::infra::diagnostics::diagnose(&state.ctx).await {
        Ok(report) => ok(report).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/storage/health",
    tag = "system",
    responses(
        (status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_storage_health(State(state): State<ApiState>) -> impl IntoResponse {
    match wf_api::infra::diagnostics::health(&state.ctx).await {
        Ok(report) => ok(report).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/storage/stats",
    tag = "system",
    responses(
        (status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_storage_stats(State(state): State<ApiState>) -> impl IntoResponse {
    match wf_api::infra::diagnostics::item_counts(&state.ctx).await {
        Ok(counts) => ok(counts).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/health",
    tag = "system",
    responses(
        (status = 200, description = "Success", body = crate::envelope::ApiEnvelope<HealthView>),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_health(State(state): State<ApiState>) -> impl IntoResponse {
    let snapshot = state.ctx.storage.ops_snapshot();
    let total_ops = snapshot.save.count()
        + snapshot.load.count()
        + snapshot.delete.count()
        + snapshot.list.count()
        + snapshot.exists.count()
        + snapshot.clear.count()
        + snapshot.batch.count();
    let computer = match state.ctx.computer_readiness() {
        Some(handle) => {
            let mut readiness = handle.read().await.clone();
            if readiness.ready {
                if let Some(driver) = state.ctx.computer_driver() {
                    let backend: &dyn wf_api::ManagedBackend = driver;
                    readiness = readiness
                        .with_sessions(backend.live_handle_count().await, backend.last_release());
                }
            }
            Some(serde_json::to_value(readiness).unwrap_or(serde_json::Value::Null))
        }
        None => None,
    };
    let browser = match state.ctx.browser_readiness() {
        Some(handle) => {
            let mut readiness = handle.read().await.clone();
            if readiness.ready {
                if let Some(driver) = state.ctx.browser_driver() {
                    let backend: &dyn wf_api::ManagedBackend = driver;
                    readiness = readiness
                        .with_spaces(backend.live_handle_count().await, backend.last_release());
                }
            }
            Some(serde_json::to_value(readiness).unwrap_or(serde_json::Value::Null))
        }
        None => None,
    };
    ok(HealthView {
        ready: true,
        persistence: state.ctx.persistence.health(),
        storage: format!("{total_ops} ops"),
        computer,
        browser,
    })
    .into_response()
}

#[utoipa::path(
    get,
    path = "/system/diagnostics",
    tag = "system",
    responses(
        (status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_diagnostics(State(state): State<ApiState>) -> impl IntoResponse {
    match wf_api::infra::diagnostics::health(&state.ctx).await {
        Ok(report) => ok(report).into_response(),
        Err(e) => error_response(e),
    }
}

#[utoipa::path(
    get,
    path = "/system/event-health",
    tag = "system",
    responses(
        (status = 200, description = "Success", body = crate::envelope::ApiEnvelope<serde_json::Value>),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_event_health(State(state): State<ApiState>) -> impl IntoResponse {
    match wf_api::infra::events::event_system_health(&state.ctx).await {
        Ok(health) => {
            let mut body = serde_json::to_value(health).unwrap_or(serde_json::Value::Null);
            if let serde_json::Value::Object(ref mut map) = body {
                map.insert("sse".to_string(), super::events::sse_transport_stats());
                map.insert("ws".to_string(), crate::ws::ws_transport_stats());
            }
            ok(body).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body as AxBody;
    use axum::http::Request;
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

    async fn get(ctx: Arc<ApiContext>, uri: &str) -> Response {
        crate::router::api_router(ctx)
            .oneshot(Request::builder().uri(uri).body(AxBody::empty()).unwrap())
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
    async fn health_endpoint_reports_ready() {
        let ctx = make_ctx();
        let response = get(ctx, "/health").await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = json_body(response).await;
        assert_eq!(body["success"], true);
        assert_eq!(body["data"]["ready"], true);
        // No `[computer]` or `[browser]` section was wired: the fields are
        // absent, not fabricated "disabled" objects.
        assert!(body["data"].get("computer").is_none());
        assert!(body["data"].get("browser").is_none());
    }

    #[tokio::test]
    async fn health_endpoint_exposes_computer_readiness() {
        let ctx = Arc::new(
            ApiContext::new(
                wf_storage::context::StorageContext::new_memory(),
                Arc::new(wf_resource::registry::ResourceRegistries::new()),
            )
            .with_computer_readiness(wf_api::new_readiness()),
        );
        let response = get(ctx, "/health").await;
        let body = json_body(response).await;
        let computer = &body["data"]["computer"];
        assert_eq!(computer["enabled"], false);
        assert_eq!(computer["ready"], false);
        assert_eq!(computer["backend"], "none");
    }

    #[tokio::test]
    async fn health_endpoint_exposes_browser_readiness() {
        let ctx = Arc::new(
            ApiContext::new(
                wf_storage::context::StorageContext::new_memory(),
                Arc::new(wf_resource::registry::ResourceRegistries::new()),
            )
            .with_browser_readiness(wf_api::new_browser_readiness()),
        );
        let response = get(ctx, "/health").await;
        let body = json_body(response).await;
        let browser = &body["data"]["browser"];
        assert_eq!(browser["enabled"], false);
        assert_eq!(browser["ready"], false);
    }

    #[tokio::test]
    async fn system_endpoints_report_healthy() {
        let ctx = make_ctx();
        for uri in ["/system/diagnostics", "/system/event-health"] {
            let response = get(ctx.clone(), uri).await;
            assert_eq!(response.status(), axum::http::StatusCode::OK, "uri: {uri}");
            let body = json_body(response).await;
            assert_eq!(body["success"], true, "uri: {uri}");
        }

        let diagnostics = get(ctx, "/system/diagnostics").await;
        let body = json_body(diagnostics).await;
        assert_eq!(body["data"]["healthy"], true);
    }

    #[tokio::test]
    async fn root_and_info_endpoints_exist() {
        let ctx = make_ctx();
        let root = get(ctx.clone(), "/").await;
        assert_eq!(root.status(), axum::http::StatusCode::OK);
        let body = json_body(root).await;
        assert_eq!(body["success"], true);
        assert_eq!(body["data"]["message"], "Modular Agent Framework Server");
        assert_eq!(body["data"]["endpoints"]["websocket (WS)"], "/api/v1/ws");

        let info = get(ctx, "/api/v1/info").await;
        assert_eq!(info.status(), axum::http::StatusCode::OK);
        let body = json_body(info).await;
        assert_eq!(body["data"]["apiVersion"], "v1");
        assert!(!body["data"]["timestamp"].as_str().unwrap().is_empty());
    }

    #[tokio::test]
    async fn storage_endpoints_report_healthy() {
        let ctx = make_ctx();
        for uri in ["/api/v1/storage/health", "/api/v1/storage/diagnose"] {
            let response = get(ctx.clone(), uri).await;
            assert_eq!(response.status(), axum::http::StatusCode::OK, "uri: {uri}");
            let body = json_body(response).await;
            assert_eq!(body["success"], true, "uri: {uri}");
            assert_eq!(body["data"]["healthy"], true, "uri: {uri}");
        }

        let stats = get(ctx, "/api/v1/storage/stats").await;
        assert_eq!(stats.status(), axum::http::StatusCode::OK);
        let body = json_body(stats).await;
        assert_eq!(body["success"], true);
        assert_eq!(body["data"]["workflow"], 0);
    }
}
