//! External ACP agent routes: configured-agent listing with passive
//! status, explicit initialize-only probing, authentication, settings
//! entry editing with hot reload, and direct sessions (create, turn,
//! read, delete) against external agents. Listing never starts a
//! connection; probing starts and tears down one initialize-only
//! connection without creating a session.

use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use std::collections::HashMap;
use utoipa::ToSchema;

use crate::envelope::{error_response, ok};
use crate::extract::IdPath;
use crate::router::ApiState;

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct AcpAuthenticateBody {
    pub method_id: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct AcpCreateSessionBody {
    pub agent_id: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub load_session: bool,
    #[serde(default)]
    pub system_prompt: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct AcpDirectTurnBody {
    pub prompt: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub config_options: Option<HashMap<String, serde_json::Value>>,
    /// Turn wall-clock bound in milliseconds.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/acp/agents", get(handle_list_acp_agents))
        .route("/acp/agents/{id}/probe", post(handle_probe_acp_agent))
        .route(
            "/acp/agents/{id}/authenticate",
            post(handle_authenticate_acp_agent),
        )
        .route(
            "/acp/agents/{id}",
            put(handle_upsert_acp_agent).delete(handle_delete_acp_agent),
        )
        .route("/acp/sessions", post(handle_create_acp_session))
        .route(
            "/acp/sessions/{id}",
            get(handle_get_acp_session).delete(handle_delete_acp_session),
        )
        .route("/acp/sessions/{id}/turns", post(handle_acp_direct_turn))
}

/// Replace secret-bearing config values (stdio `env` entries and remote
/// `headers` entries) with a redaction marker, keeping keys visible so
/// operators can see what is configured without learning its value.
fn scrub_acp_config_secrets(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, entry) in map.iter_mut() {
                if key == "env" || key == "headers" {
                    if let serde_json::Value::Object(inner) = entry {
                        for secret in inner.values_mut() {
                            *secret = serde_json::Value::String("<redacted>".to_string());
                        }
                        continue;
                    }
                }
                scrub_acp_config_secrets(entry);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                scrub_acp_config_secrets(item);
            }
        }
        _ => {}
    }
}

fn agent_info_value(info: &wf_api::AcpAgentInfo) -> serde_json::Value {
    // Listing must never return operator secrets from the local
    // settings file: stdio env values and remote headers are scrubbed
    // before the config leaves the server.
    let mut config = serde_json::to_value(&info.config).unwrap_or(serde_json::Value::Null);
    scrub_acp_config_secrets(&mut config);
    serde_json::json!({
        "agent_id": info.agent_id,
        "status": info.status,
        "config": config,
        "snapshot": info.snapshot,
    })
}

fn api_error(message: impl Into<String>) -> axum::response::Response {
    error_response(wf_api::ApiError::Validation(message.into()))
}

#[utoipa::path(
    get,
    path = "/api/v1/acp/agents",
    tag = "acp",
    responses(
        (status = 200, description = "Configured external ACP agents", body = serde_json::Value),
        (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_list_acp_agents(State(state): State<ApiState>) -> impl IntoResponse {
    let agents: Vec<serde_json::Value> = wf_api::acp_agents(&state.ctx)
        .iter()
        .map(agent_info_value)
        .collect();
    ok(agents).into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/acp/agents/{id}/probe",
    tag = "acp",
    params(IdPath),
    responses(
        (status = 200, description = "Negotiation snapshot", body = serde_json::Value),
        (status = 400, description = "Probe failed", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_probe_acp_agent(
    State(state): State<ApiState>,
    Path(IdPath { id }): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::acp_probe(&state.ctx, &id).await {
        Ok(snapshot) => {
            let value = serde_json::to_value(snapshot).unwrap_or(serde_json::Value::Null);
            ok(value).into_response()
        }
        Err(message) => api_error(message),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/acp/agents/{id}/authenticate",
    tag = "acp",
    params(IdPath),
    request_body = AcpAuthenticateBody,
    responses(
        (status = 200, description = "Refreshed negotiation snapshot", body = serde_json::Value),
        (status = 400, description = "Authentication failed", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_authenticate_acp_agent(
    State(state): State<ApiState>,
    Path(IdPath { id }): Path<IdPath>,
    Json(body): Json<AcpAuthenticateBody>,
) -> impl IntoResponse {
    match wf_api::acp_authenticate(&state.ctx, &id, &body.method_id).await {
        Ok(snapshot) => {
            let value = serde_json::to_value(snapshot).unwrap_or(serde_json::Value::Null);
            ok(value).into_response()
        }
        Err(message) => api_error(message),
    }
}

#[utoipa::path(
    put,
    path = "/api/v1/acp/agents/{id}",
    tag = "acp",
    params(IdPath),
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Registered agent entry", body = serde_json::Value),
        (status = 400, description = "Invalid agent entry", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_upsert_acp_agent(
    State(state): State<ApiState>,
    Path(IdPath { id }): Path<IdPath>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    let config: wf_types::tool::acp_connection::AcpAgentConfig = match serde_json::from_value(body)
    {
        Ok(config) => config,
        Err(error) => {
            return api_error(format!("invalid ACP agent config: {error}"));
        }
    };
    match wf_api::acp_upsert_agent(&state.ctx, &id, config).await {
        Ok(info) => ok(agent_info_value(&info)).into_response(),
        Err(message) => api_error(message),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/acp/agents/{id}",
    tag = "acp",
    params(IdPath),
    responses(
        (status = 200, description = "Deleted agent entry", body = serde_json::Value),
        (status = 400, description = "Delete failed", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_acp_agent(
    State(state): State<ApiState>,
    Path(IdPath { id }): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::acp_delete_agent(&state.ctx, &id).await {
        Ok(()) => ok(serde_json::json!({"deleted": id})).into_response(),
        Err(message) => api_error(message),
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/acp/sessions",
    tag = "acp",
    request_body = AcpCreateSessionBody,
    responses(
        (status = 200, description = "Created direct session", body = serde_json::Value),
        (status = 400, description = "Create failed", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_create_acp_session(
    State(state): State<ApiState>,
    Json(body): Json<AcpCreateSessionBody>,
) -> impl IntoResponse {
    match wf_api::acp_create_direct_session(
        &state.ctx,
        &body.agent_id,
        body.cwd.map(std::path::PathBuf::from),
        body.session_id,
        body.load_session,
        body.system_prompt,
    )
    .await
    {
        Ok(info) => {
            let value = serde_json::to_value(info).unwrap_or(serde_json::Value::Null);
            ok(value).into_response()
        }
        Err(message) => api_error(message),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/acp/sessions/{id}",
    tag = "acp",
    params(IdPath),
    responses(
        (status = 200, description = "Direct session with history", body = serde_json::Value),
        (status = 400, description = "Session not found", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_get_acp_session(
    State(state): State<ApiState>,
    Path(IdPath { id }): Path<IdPath>,
) -> impl IntoResponse {
    match wf_api::acp_direct_session(&state.ctx, &id).await {
        Ok(info) => {
            let value = serde_json::to_value(info).unwrap_or(serde_json::Value::Null);
            ok(value).into_response()
        }
        Err(message) => api_error(message),
    }
}

#[utoipa::path(
    delete,
    path = "/api/v1/acp/sessions/{id}",
    tag = "acp",
    params(IdPath),
    responses(
        (status = 200, description = "Deleted direct session", body = serde_json::Value),
        (status = 400, description = "Delete failed", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_delete_acp_session(
    State(state): State<ApiState>,
    Path(IdPath { id }): Path<IdPath>,
) -> impl IntoResponse {
    let deleted = wf_api::acp_delete_direct_session(&state.ctx, &id).await;
    ok(serde_json::json!({"deleted": deleted, "session_id": id})).into_response()
}

#[utoipa::path(
    post,
    path = "/api/v1/acp/sessions/{id}/turns",
    tag = "acp",
    params(IdPath),
    request_body = AcpDirectTurnBody,
    responses(
        (status = 200, description = "Prompt turn outcome", body = serde_json::Value),
        (status = 400, description = "Prompt failed", body = crate::envelope::ErrorResponse),
    ),
    security(("api_key" = []))
)]
pub(crate) async fn handle_acp_direct_turn(
    State(state): State<ApiState>,
    Path(IdPath { id }): Path<IdPath>,
    Json(body): Json<AcpDirectTurnBody>,
) -> impl IntoResponse {
    let config_options = match body.config_options {
        Some(values) => {
            let mut converted = HashMap::with_capacity(values.len());
            for (key, value) in values {
                let converted_value = match value {
                    serde_json::Value::Bool(flag) => {
                        wf_types::tool::acp_connection::AcpConfigValue::Bool(flag)
                    }
                    serde_json::Value::String(option_id) => {
                        wf_types::tool::acp_connection::AcpConfigValue::Id(option_id)
                    }
                    other => {
                        return api_error(format!(
                            "config option '{key}' must be a boolean or a string value id, got {other}"
                        ));
                    }
                };
                converted.insert(key, converted_value);
            }
            Some(converted)
        }
        None => None,
    };
    match wf_api::acp_run_direct_turn(
        &state.ctx,
        &id,
        &body.prompt,
        body.mode,
        config_options,
        body.timeout_ms,
    )
    .await
    {
        Ok(outcome) => {
            let value = serde_json::to_value(outcome).unwrap_or(serde_json::Value::Null);
            ok(value).into_response()
        }
        Err(message) => api_error(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_scrub_redacts_env_and_headers_only() {
        let mut value = serde_json::json!({
            "type": "stdio",
            "command": "my-agent",
            "env": { "API_KEY": "sk-secret" },
            "trust": "unknown",
            "headers": { "Authorization": "Bearer secret" }
        });
        scrub_acp_config_secrets(&mut value);
        assert_eq!(value["env"]["API_KEY"], "<redacted>");
        assert_eq!(value["headers"]["Authorization"], "<redacted>");
        assert_eq!(value["command"], "my-agent");
        assert_eq!(value["trust"], "unknown");
    }
}
