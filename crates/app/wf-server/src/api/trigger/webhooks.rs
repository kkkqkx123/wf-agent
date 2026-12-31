//! Webhook ingress gateway: external events enter the trigger system here.
//!
//! Unrelated to the engine hook pipeline (`wf-execution-shared::hooks`):
//! this module only translates external HTTP calls into trigger events.
//!
//! Each trigger template carrying a webhook `TriggerProducer` is mounted
//! as `POST /api/v1/webhooks/{name}` (the template name is the mount
//! point; no separate path is declared). The gateway's job ends at
//! ingress: authenticate, route the execution, fold the body into event
//! metadata and publish a `NODE_CUSTOM_EVENT` through
//! `TriggerSource::translate_webhook_to_condition`. Matching, competition,
//! quota and action execution all stay in the listener, so webhooks add no
//! competition dimension.
//!
//! Execution routing: a body field `execution_id` names a live execution
//! (execution-scoped targets); without one only creation targets are served
//! (published without `execution_id` for the cold-start actions).
//!
//! Caller idempotency: a body field `fire_id` (non-empty string) is reused as
//! the trigger fire identifier, so retries resending the same body share the
//! per-fire budget key and ledger trace. Without one the gateway stamps the
//! arrival time, and every retry counts as a new fire.
//!
//! A successful response means the event was published to the bus
//! (at-most-once delivery). Template matching and action execution happen
//! asynchronously in the listener afterwards and are not guaranteed by
//! this response: the event may match no template, lose its competition
//! scope, or be dropped under load.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Json;
use wf_api::Registry;
use wf_api::{
    TriggerProducer, TriggerTarget, WebhookAuth, FIRE_ID_METADATA_KEY,
    PRODUCER_SOURCE_METADATA_KEY, TRIGGER_INPUT_METADATA_KEY,
};

use crate::envelope::{err, ok, InvalidParams};
use crate::router::ApiState;

/// Body keys never copied into event metadata.
const RESERVED_BODY_KEYS: [&str; 2] = ["execution_id", "fire_id"];

pub(crate) fn routes() -> axum::Router<ApiState> {
    axum::Router::new().route("/webhooks/{name}", post(handle_webhook_fire))
}

#[derive(serde::Serialize, utoipa::ToSchema)]
pub(crate) struct FireResponse {
    /// True when the webhook event was accepted and published to the
    /// event bus. It does not mean a template matched or an action ran:
    /// matching and execution are asynchronous listener work.
    fired: bool,
    execution_id: Option<String>,
    fire_id: String,
}

#[utoipa::path(
    post,
    path = "/api/v1/webhooks/{name}",
    tag = "trigger",
    params(("name" = String, Path, description = "name")),
    request_body = serde_json::Value,
    responses((status = 200, description = "Success", body = crate::envelope::ApiEnvelope<crate::api::trigger::webhooks::FireResponse>), (status = 400, description = "Invalid parameters", body = crate::envelope::ErrorResponse), (status = 500, description = "Internal server error", body = crate::envelope::ErrorResponse)),
    security(("api_key" = []))
)]
pub(crate) async fn handle_webhook_fire(
    State(state): State<ApiState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let Some(template) = state.ctx.registries.trigger_templates().get(&name) else {
        return err(InvalidParams::validation(format!(
            "unknown webhook '{}'",
            name
        )))
        .into_response();
    };
    let Some(TriggerProducer::Webhook(spec)) = &template.producer else {
        return err(InvalidParams::validation(format!(
            "trigger '{}' is not a webhook",
            name
        )))
        .into_response();
    };
    let spec = spec.clone();
    if let Err(e) = spec.validate(&name) {
        return err(InvalidParams::validation(e)).into_response();
    }

    if !check_auth(&spec.auth, &headers) {
        return crate::envelope::unauthorized("webhook authentication failed");
    }

    let body_execution_id = body
        .get("execution_id")
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let creating = spec.target.is_creating();
    // Execution routing: scoped targets need a live execution id; creation
    // targets publish execution-less for the cold-start actions.
    let execution_id = match (&spec.target, body_execution_id) {
        (TriggerTarget::ExecutionScoped, Some(id)) if !id.is_empty() => Some(id),
        (TriggerTarget::ExecutionScoped, _) => {
            return err(InvalidParams::validation(format!(
                "webhook '{}' targets a live execution but the body carries no execution_id",
                name
            )))
            .into_response();
        }
        (TriggerTarget::Create { .. }, _) => None,
    };

    let fire_id = body
        .get("fire_id")
        .and_then(|value| value.as_str())
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}:{}", name, wf_api::now()));
    let mut metadata: HashMap<String, serde_json::Value> = HashMap::from([
        (
            PRODUCER_SOURCE_METADATA_KEY.to_string(),
            serde_json::json!("webhook"),
        ),
        ("fired_at".to_string(), serde_json::json!(wf_api::now())),
        (
            FIRE_ID_METADATA_KEY.to_string(),
            serde_json::json!(fire_id.clone()),
        ),
    ]);
    let mapped = fold_body(&body, spec.input_mapping.as_deref());
    if creating {
        // The creation runners read their input from one well-known key
        // (shared with the scheduler contract).
        metadata.insert(TRIGGER_INPUT_METADATA_KEY.to_string(), mapped.clone());
    }
    if let serde_json::Value::Object(map) = mapped {
        for (key, value) in map {
            if RESERVED_BODY_KEYS.contains(&key.as_str()) {
                continue;
            }
            metadata.insert(key, value);
        }
    }

    let event = wf_api::BaseEvent {
        id: wf_api::generate_id(),
        r#type: wf_api::EventType::NodeCustomEvent,
        timestamp: wf_api::now(),
        workflow_id: None,
        execution_id: execution_id.clone(),
        agent_loop_id: None,
        event_name: Some(name.clone()),
        metadata: Some(metadata),
    };
    if let Err(e) = state.ctx.event_bus.publish(event) {
        return err(InvalidParams::validation(format!(
            "webhook '{}' failed to publish: {}",
            name, e
        )))
        .into_response();
    }
    ok(FireResponse {
        fired: true,
        execution_id,
        fire_id,
    })
    .into_response()
}

/// Fold the request body into event metadata: the `input_mapping` whitelist
/// picks body keys, absent mapping copies the whole object body.
fn fold_body(body: &serde_json::Value, mapping: Option<&[String]>) -> serde_json::Value {
    let Some(object) = body.as_object() else {
        return serde_json::Value::Object(Default::default());
    };
    match mapping {
        Some(keys) => {
            let mut picked = serde_json::Map::new();
            for key in keys {
                if let Some(value) = object.get(key) {
                    picked.insert(key.clone(), value.clone());
                }
            }
            serde_json::Value::Object(picked)
        }
        None => body.clone(),
    }
}

/// Per-hook authentication: `None` passes, `Token` compares against the
/// `Authorization: Bearer` or `x-hook-token` header in constant time.
fn check_auth(auth: &WebhookAuth, headers: &HeaderMap) -> bool {
    match auth {
        WebhookAuth::None => true,
        WebhookAuth::Token { token } => {
            let presented = headers
                .get("x-hook-token")
                .and_then(|value| value.to_str().ok())
                .map(str::to_string)
                .or_else(|| {
                    headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| value.strip_prefix("Bearer "))
                        .map(str::to_string)
                });
            presented
                .as_deref()
                .is_some_and(|p| constant_time_eq(p, token))
        }
    }
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header::{HeaderName, HeaderValue};

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(
                HeaderName::from_bytes(name.as_bytes()).expect("valid header name"),
                HeaderValue::from_str(value).expect("valid header value"),
            );
        }
        map
    }

    #[test]
    fn hook_auth_accepts_configured_token_from_either_header() {
        let auth = WebhookAuth::Token {
            token: "s3cret".to_string(),
        };
        assert!(check_auth(&WebhookAuth::None, &HeaderMap::new()));
        assert!(check_auth(&auth, &headers(&[("x-hook-token", "s3cret")])));
        assert!(check_auth(
            &auth,
            &headers(&[("authorization", "Bearer s3cret")])
        ));
        assert!(check_auth(
            &auth,
            &headers(&[
                ("authorization", "Bearer wrong"),
                ("x-hook-token", "s3cret"),
            ])
        ));
    }

    #[test]
    fn hook_auth_rejects_missing_wrong_and_malformed_tokens() {
        let auth = WebhookAuth::Token {
            token: "s3cret".to_string(),
        };
        assert!(!check_auth(&auth, &HeaderMap::new()));
        assert!(!check_auth(&auth, &headers(&[("x-hook-token", "wrong")])));
        assert!(!check_auth(&auth, &headers(&[("authorization", "s3cret")])));
        assert!(!check_auth(
            &auth,
            &headers(&[("authorization", "Basic s3cret")])
        ));
        assert!(!constant_time_eq("short", "s3cret"));
        assert!(!constant_time_eq("s3creT", "s3cret"));
        assert!(constant_time_eq("", ""));
    }

    #[test]
    fn fold_body_honours_the_mapping_and_non_object_inputs() {
        let body = serde_json::json!({
            "keep": 1,
            "drop": 2,
            "nested": {"a": true}
        });
        let selected = fold_body(&body, Some(&["keep".to_string(), "missing".to_string()]));
        assert_eq!(selected, serde_json::json!({"keep": 1}));

        let whole = fold_body(&body, None);
        assert_eq!(whole, body);

        let scalar = fold_body(&serde_json::json!("text"), Some(&[]));
        assert_eq!(scalar, serde_json::json!({}));
    }
}
