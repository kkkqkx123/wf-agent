//! Result semantics for desktop actions.
//!
//! A driver call is not binary. `isError: false` only means the request was
//! accepted: the payload also reports whether the action was observed to take
//! effect, which route produced it, and whether it went through the background
//! path or stole the user's focus. Treating "sent" as "done" is how an agent
//! ends up clicking a row of dead buttons and reporting success, so the effect
//! is carried into the model-visible result instead of being flattened away.

use serde_json::{json, Value};

use crate::tool_failure::ToolFailureCode;

/// The action was observed to take effect.
pub const EFFECT_CONFIRMED: &str = "confirmed";
/// Part of the action took effect.
pub const EFFECT_PARTIAL: &str = "partial";
/// The action was dispatched but could not be verified.
pub const EFFECT_UNVERIFIABLE: &str = "unverifiable";
/// The action was dispatched and probably had no effect.
pub const EFFECT_SUSPECTED_NOOP: &str = "suspected_noop";
/// The driver refused to act.
pub const EFFECT_REFUSED: &str = "refused";

/// How far an action got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionEffect {
    Confirmed,
    Partial,
    Unverifiable,
    SuspectedNoop,
    Refused,
    /// The backend did not report an effect at all.
    Unreported,
}

impl ActionEffect {
    /// Read an effect from the driver's spelling. Unknown values stay
    /// `Unreported` rather than being optimistically upgraded.
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some(EFFECT_CONFIRMED) => ActionEffect::Confirmed,
            Some(EFFECT_PARTIAL) => ActionEffect::Partial,
            Some(EFFECT_UNVERIFIABLE) => ActionEffect::Unverifiable,
            Some(EFFECT_SUSPECTED_NOOP) => ActionEffect::SuspectedNoop,
            Some(EFFECT_REFUSED) => ActionEffect::Refused,
            _ => ActionEffect::Unreported,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ActionEffect::Confirmed => EFFECT_CONFIRMED,
            ActionEffect::Partial => EFFECT_PARTIAL,
            ActionEffect::Unverifiable => EFFECT_UNVERIFIABLE,
            ActionEffect::SuspectedNoop => EFFECT_SUSPECTED_NOOP,
            ActionEffect::Refused => EFFECT_REFUSED,
            ActionEffect::Unreported => "unreported",
        }
    }

    /// Whether the result is a success the caller should not trust blindly.
    pub fn is_unverified(self) -> bool {
        matches!(
            self,
            ActionEffect::Unverifiable | ActionEffect::SuspectedNoop
        )
    }

    /// Whether the effect means the call failed.
    pub fn is_failure(self) -> bool {
        matches!(self, ActionEffect::Partial | ActionEffect::Refused)
    }
}

/// Facts read from one driver result payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverOutcome {
    pub effect: ActionEffect,
    pub route: Option<String>,
    pub delivery: Option<String>,
    pub is_error: bool,
    pub error_code: Option<String>,
    pub summary: Option<String>,
}

impl DriverOutcome {
    /// Read the outcome facts out of one `tools/call` result.
    pub fn read(result: &Value) -> Self {
        let structured = result.get("structuredContent");
        let effect = structured
            .and_then(|value| value.get("effect"))
            .and_then(Value::as_str);
        let route = structured
            .and_then(|value| value.get("route"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let delivery = structured
            .and_then(|value| value.get("delivery"))
            .and_then(|delivery| delivery.get("mode").or(Some(delivery)))
            .and_then(Value::as_str)
            .map(str::to_string);
        let summary = structured
            .and_then(|value| value.get("summary"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let error_code = driver_error_code(result);
        Self {
            effect: ActionEffect::parse(effect),
            route,
            delivery,
            is_error: result
                .get("isError")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            error_code,
            summary,
        }
    }

    /// Whether this result must be reported as a failure.
    pub fn is_failure(&self) -> bool {
        self.is_error || self.effect.is_failure()
    }

    /// Compact one-line marker shown above the driver's own text. Empty when
    /// the action was confirmed and used the background route, so the common
    /// case costs nothing.
    pub fn marker(&self) -> Option<String> {
        let notable = self.effect != ActionEffect::Confirmed
            || self.delivery.as_deref() == Some("foreground");
        if !notable {
            return None;
        }
        let mut parts = vec![format!("effect={}", self.effect.as_str())];
        if let Some(route) = self.route.as_deref() {
            parts.push(format!("route={route}"));
        }
        if let Some(delivery) = self.delivery.as_deref() {
            parts.push(format!("delivery={delivery}"));
        }
        if self.effect.is_unverified() {
            parts.push("sent, not verified - confirm before relying on it".to_string());
        }
        Some(format!("[{}]", parts.join("; ")))
    }
}

/// Driver-side stable code for a failed call.
///
/// Success payloads carry `effect` at the top level; failures are normalized
/// into a refusal envelope with `code` (sometimes nested under `error`), and
/// some platforms report the code inside `error.code` only.
pub fn driver_error_code(result: &Value) -> Option<String> {
    let structured = result.get("structuredContent")?;
    if let Some(code) = structured.get("code").and_then(Value::as_str) {
        return Some(code.to_string());
    }
    if let Some(code) = structured
        .get("error")
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
    {
        return Some(code.to_string());
    }
    result
        .get("error")
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Failure class for a driver code.
///
/// Retryability follows the class, so codes that a fresh observation could
/// recover from stay `tool_reported_failure` and codes that need the user are
/// `timeout` (retryable) or a denial (terminal).
pub fn failure_code_for_driver_code(code: Option<&str>) -> ToolFailureCode {
    let Some(code) = code.map(str::trim).filter(|code| !code.is_empty()) else {
        return ToolFailureCode::ToolReported;
    };
    match code {
        // The user is driving the desktop right now; waiting and retrying is
        // the documented recovery.
        "user_busy" => ToolFailureCode::Timeout,
        // The OS permission is missing. Retrying cannot fix it.
        "permission_denied" | "permission_required" | "permissions_pending" => {
            ToolFailureCode::ScopeDenied
        }
        // A configured policy refused the action.
        "policy_denied" | "approval_denied" | "consent_denied" => ToolFailureCode::ApprovalDenied,
        // The target is gone; re-observing is the fix.
        "target_missing" | "target_unavailable" | "capture_not_found" => ToolFailureCode::NotFound,
        // A predicate or argument the driver cannot interpret.
        "unsupported_predicate" | "invalid_predicate" | "param_invalid" => {
            ToolFailureCode::ParamInvalid
        }
        // The transport, token or server is at fault.
        "unauthorized" | "invalid_token" | "token_missing" => ToolFailureCode::UpstreamError,
        // The driver produced a payload it could not validate.
        "tool_output_invalid" => ToolFailureCode::Internal,
        // Everything else - stale captures, revision conflicts, a background
        // route that was unavailable, an ended session - is reported to the
        // model, which decides between re-observing and changing approach.
        _ => ToolFailureCode::ToolReported,
    }
}

/// Whether a driver code means the session behind the call is gone and a
/// fresh `start_session` would restore it.
pub fn is_session_lost(code: Option<&str>) -> bool {
    matches!(
        code.map(str::trim),
        Some("session_not_started") | Some("session_ended") | Some("session_unavailable")
    )
}

/// Build the model-visible payload for one call.
///
/// `blocks` carries the driver's own content (text plus screenshots);
/// `driver_facts` keeps the structured payload for audit without printing a
/// second copy of it into the conversation.
pub fn call_payload(
    blocks: Vec<Value>,
    outcome: &DriverOutcome,
    driver_facts: Option<Value>,
    failure: Option<(ToolFailureCode, String)>,
) -> Value {
    let mut payload = serde_json::Map::new();
    payload.insert("content".to_string(), Value::Array(blocks));
    match failure {
        Some((code, message)) => {
            payload.insert("success".to_string(), Value::Bool(false));
            payload.insert("error".to_string(), Value::String(message));
            payload.insert(
                "error_code".to_string(),
                Value::String(code.as_str().to_string()),
            );
        }
        None => {
            payload.insert("success".to_string(), Value::Bool(true));
            payload.insert(
                "effect".to_string(),
                Value::String(outcome.effect.as_str().to_string()),
            );
            payload.insert(
                "unverified".to_string(),
                Value::Bool(outcome.effect.is_unverified()),
            );
        }
    }
    if let Some(route) = outcome.route.as_deref() {
        payload.insert("route".to_string(), Value::String(route.to_string()));
    }
    if let Some(delivery) = outcome.delivery.as_deref() {
        payload.insert("delivery".to_string(), Value::String(delivery.to_string()));
    }
    if let Some(code) = outcome.error_code.as_deref() {
        payload.insert("driver_code".to_string(), Value::String(code.to_string()));
    }
    if let Some(facts) = driver_facts {
        payload.insert("driver".to_string(), facts);
    }
    Value::Object(payload)
}

/// Convert a driver content array into model-facing blocks.
///
/// `text_only` replaces screenshots with a placeholder instead of dropping
/// them, so a text-only run still tells the model what it did not see.
pub fn driver_blocks(result: &Value, text_only: bool, max_images: usize) -> Vec<Value> {
    let mut blocks: Vec<Value> = Vec::new();
    let mut images = 0usize;
    let Some(items) = result.get("content").and_then(Value::as_array) else {
        return blocks;
    };
    for item in items {
        match item.get("type").and_then(Value::as_str) {
            Some("image") => {
                if text_only {
                    blocks.push(json!({
                        "type": "text",
                        "text": "[screenshot omitted: text-only observations are configured]",
                    }));
                    continue;
                }
                if images >= max_images {
                    blocks.push(json!({
                        "type": "text",
                        "text": format!(
                            "[screenshot omitted: at most {max_images} images are forwarded per call]"
                        ),
                    }));
                    continue;
                }
                images += 1;
                blocks.push(item.clone());
            }
            _ => blocks.push(item.clone()),
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action_result(effect: &str, delivery: &str) -> Value {
        json!({
            "content": [{"type": "text", "text": "Clicked."}],
            "isError": false,
            "structuredContent": {
                "effect": effect,
                "route": "accessibility",
                "delivery": {"mode": delivery},
                "summary": "Clicked.",
            },
        })
    }

    #[test]
    fn confirmed_background_results_stay_quiet() {
        let outcome = DriverOutcome::read(&action_result("confirmed", "background"));
        assert_eq!(outcome.effect, ActionEffect::Confirmed);
        assert!(!outcome.is_failure());
        assert!(outcome.marker().is_none());
    }

    #[test]
    fn foreground_results_are_marked_even_when_confirmed() {
        let outcome = DriverOutcome::read(&action_result("confirmed", "foreground"));
        let marker = outcome.marker().expect("marked");
        assert!(marker.contains("delivery=foreground"), "{marker}");
    }

    #[test]
    fn unverified_results_are_successes_with_a_warning() {
        for effect in ["unverifiable", "suspected_noop"] {
            let outcome = DriverOutcome::read(&action_result(effect, "background"));
            assert!(!outcome.is_failure(), "{effect}");
            assert!(outcome.effect.is_unverified(), "{effect}");
            let marker = outcome.marker().expect("marked");
            assert!(marker.contains("not verified"), "{marker}");
        }
    }

    #[test]
    fn partial_and_refused_are_failures() {
        assert!(DriverOutcome::read(&action_result("partial", "background")).is_failure());
        assert!(DriverOutcome::read(&action_result("refused", "background")).is_failure());
    }

    #[test]
    fn error_results_expose_their_code() {
        let result = json!({
            "content": [{"type": "text", "text": "element_token is stale"}],
            "isError": true,
            "structuredContent": {"code": "capture_expired"},
        });
        let outcome = DriverOutcome::read(&result);
        assert!(outcome.is_error);
        assert_eq!(outcome.error_code.as_deref(), Some("capture_expired"));
        assert_eq!(
            failure_code_for_driver_code(outcome.error_code.as_deref()),
            ToolFailureCode::ToolReported
        );
    }

    #[test]
    fn nested_error_codes_are_read() {
        let result = json!({
            "content": [],
            "isError": true,
            "structuredContent": {"error": {"code": "permission_denied"}},
        });
        assert_eq!(
            DriverOutcome::read(&result).error_code.as_deref(),
            Some("permission_denied")
        );
    }

    #[test]
    fn codes_map_to_actionable_classes() {
        assert_eq!(
            failure_code_for_driver_code(Some("user_busy")),
            ToolFailureCode::Timeout
        );
        assert_eq!(
            failure_code_for_driver_code(Some("permission_denied")),
            ToolFailureCode::ScopeDenied
        );
        assert_eq!(
            failure_code_for_driver_code(Some("policy_denied")),
            ToolFailureCode::ApprovalDenied
        );
        assert_eq!(
            failure_code_for_driver_code(Some("target_missing")),
            ToolFailureCode::NotFound
        );
        assert_eq!(
            failure_code_for_driver_code(Some("tool_output_invalid")),
            ToolFailureCode::Internal
        );
        assert_eq!(
            failure_code_for_driver_code(None),
            ToolFailureCode::ToolReported
        );
    }

    #[test]
    fn lost_sessions_are_recognized() {
        assert!(is_session_lost(Some("session_not_started")));
        assert!(is_session_lost(Some("session_ended")));
        assert!(!is_session_lost(Some("capture_expired")));
        assert!(!is_session_lost(None));
    }

    #[test]
    fn text_only_replaces_screenshots_with_a_placeholder() {
        let result = json!({
            "content": [
                {"type": "text", "text": "window"},
                {"type": "image", "mimeType": "image/png", "data": "AAA"},
            ],
        });
        let blocks = driver_blocks(&result, true, 4);
        assert_eq!(blocks.len(), 2);
        assert!(blocks[1]["text"]
            .as_str()
            .expect("placeholder")
            .contains("text-only"));
        let blocks = driver_blocks(&result, false, 4);
        assert_eq!(blocks[1]["type"], "image");
    }

    #[test]
    fn extra_images_are_capped_with_a_marker() {
        let result = json!({
            "content": [
                {"type": "image", "mimeType": "image/png", "data": "A"},
                {"type": "image", "mimeType": "image/png", "data": "B"},
                {"type": "image", "mimeType": "image/png", "data": "C"},
            ],
        });
        let blocks = driver_blocks(&result, false, 2);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[2]["type"], "text");
        assert!(blocks[2]["text"]
            .as_str()
            .expect("marker")
            .contains("at most 2"));
    }

    #[test]
    fn success_payload_carries_effect_and_keeps_blocks() {
        let outcome = DriverOutcome::read(&action_result("unverifiable", "background"));
        let payload = call_payload(
            driver_blocks(&action_result("unverifiable", "background"), false, 4),
            &outcome,
            Some(json!({"effect": "unverifiable"})),
            None,
        );
        assert_eq!(payload["success"], true);
        assert_eq!(payload["effect"], "unverifiable");
        assert_eq!(payload["unverified"], true);
        assert!(payload["content"].is_array());
        assert_eq!(payload["driver"]["effect"], "unverifiable");
    }

    #[test]
    fn failure_payload_is_classified_once() {
        let result = json!({
            "content": [{"type": "text", "text": "window is gone"}],
            "isError": true,
            "structuredContent": {"code": "target_missing"},
        });
        let outcome = DriverOutcome::read(&result);
        let payload = call_payload(
            driver_blocks(&result, false, 4),
            &outcome,
            None,
            Some((ToolFailureCode::NotFound, "window is gone".to_string())),
        );
        assert_eq!(payload["success"], false);
        assert_eq!(payload["error_code"], "not_found");
        assert_eq!(payload["driver_code"], "target_missing");
        let failure = crate::tool_failure::ToolFailure::from_payload(None, &payload)
            .expect("classified as failure");
        assert_eq!(failure.code, ToolFailureCode::NotFound);
    }
}
