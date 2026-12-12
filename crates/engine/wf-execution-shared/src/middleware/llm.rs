//! LLM points: request shaping before the gateway and response shaping
//! after it.
//!
//! Both helpers are the only way an engine reaches these points, so the
//! streaming and blocking paths cannot drift apart: a stream that bypassed
//! the request helper would silently skip every shaping plugin.
//!
//! Rewrite rules enforced here (a violation falls back to the original
//! value, it never fails the call):
//!
//! - `messages` stays non-empty and every system message stays at the head;
//! - tool calls and their results stay paired, and no call names a tool the
//!   request does not declare;
//! - `profile_id` is not rewritable (the caller's routing decision wins);
//! - the response body text is rewritable, the tool-call list is not — an
//!   edited call list would desynchronize the next turn.

use std::borrow::Cow;

use serde_json::Value;
use wf_types::enums::MiddlewarePhase;
use wf_types::llm::LlmRequest;
use wf_types::message::{Message, MessageContentValue, MessageRole};

use super::{MiddlewareChain, MiddlewareEnvelope, MiddlewarePurpose};

/// Fields of the request body a plugin may rewrite.
pub const REQUEST_FIELDS: &[&str] = &[
    "messages",
    "tools",
    "generation",
    "parameters",
    "timeout_ms",
];

/// Read-only response metadata handed to plugins for context.
#[derive(Debug, Clone, Default)]
pub struct LlmResponseMeta {
    pub model: Option<String>,
    pub prompt_tokens: Option<u32>,
    pub completion_tokens: Option<u32>,
    /// Hash of the text the model produced, before shaping.
    pub raw_text_hash: String,
}

/// Apply `before-llm-invocation`.
///
/// Returns a [`Cow`] so the hot path allocates nothing when no plugin is
/// wired: the caller keeps the borrowed request unless a rewrite happened.
pub async fn apply_request<'a>(
    chain: &MiddlewareChain,
    purpose: MiddlewarePurpose,
    attempt: u32,
    request: &'a LlmRequest,
) -> (Cow<'a, LlmRequest>, bool) {
    if chain.is_empty() {
        return (Cow::Borrowed(request), false);
    }
    let Ok(body) = serde_json::to_value(request) else {
        tracing::warn!("llm request could not be serialized for middleware; skipping the point");
        return (Cow::Borrowed(request), false);
    };
    let envelope = MiddlewareEnvelope::new(MiddlewarePhase::BeforeLlmInvocation, purpose, body)
        .with_attempt(attempt);
    let run = chain.run(envelope).await;
    if !run.applied {
        return (Cow::Borrowed(request), false);
    }
    if let Err(reason) = validate_request_body(&run.body, &request.profile_id) {
        tracing::warn!(reason = %reason, "middleware rewrite rejected by request validation; keeping the original request");
        return (Cow::Borrowed(request), false);
    }
    match serde_json::from_value::<LlmRequest>(run.body) {
        Ok(rewritten) => (Cow::Owned(rewritten), true),
        Err(error) => {
            tracing::warn!(error = %error, "middleware rewrite does not deserialize; keeping the original request");
            (Cow::Borrowed(request), false)
        }
    }
}

/// Apply `after-llm-invocation` to the assistant message.
///
/// Only plain-text content is rewritable: a structured or block content
/// value passes through untouched, because replacing it would need the
/// caller's codec knowledge.
pub async fn apply_response(
    chain: &MiddlewareChain,
    purpose: MiddlewarePurpose,
    attempt: u32,
    message: Message,
    meta: &LlmResponseMeta,
) -> (Message, bool) {
    if chain.is_empty() {
        return (message, false);
    }
    let MessageContentValue::Text(text) = &message.content else {
        return (message, false);
    };
    let body = serde_json::json!({
        "text": text,
        "tool_call_names": message
            .tool_calls
            .as_ref()
            .map(|calls| calls.iter().map(|call| call.function.name.clone()).collect::<Vec<_>>())
            .unwrap_or_default(),
        "meta": {
            "model": meta.model,
            "prompt_tokens": meta.prompt_tokens,
            "completion_tokens": meta.completion_tokens,
            "raw_text_hash": meta.raw_text_hash,
        },
    });
    let envelope = MiddlewareEnvelope::new(MiddlewarePhase::AfterLlmInvocation, purpose, body)
        .with_attempt(attempt);
    let run = chain.run(envelope).await;
    if !run.applied {
        return (message, false);
    }
    let Some(rewritten) = run.body.get("text").and_then(Value::as_str) else {
        tracing::warn!(
            "middleware response rewrite dropped the `text` field; keeping the original message"
        );
        return (message, false);
    };
    if rewritten == text {
        return (message, false);
    }
    let mut message = message;
    message.content = MessageContentValue::Text(rewritten.to_string());
    (message, true)
}

/// Diagnostic fingerprint of the text a model produced, before shaping.
///
/// Cheap and collision-resistant enough for "which text did the plugin see"
/// correlation in logs; it is not a security primitive and never gates
/// anything.
pub fn text_fingerprint(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex()[..16].to_string()
}

/// Validate a rewritten request body against the protocol invariants the
/// provider would otherwise reject.
pub fn validate_request_body(body: &Value, expected_profile: &str) -> Result<(), String> {
    let object = body
        .as_object()
        .ok_or_else(|| "request body must be a JSON object".to_string())?;
    if let Some(profile) = object.get("profile_id").and_then(Value::as_str) {
        if profile != expected_profile {
            return Err(format!(
                "profile_id is not rewritable (got `{profile}`, expected `{expected_profile}`)"
            ));
        }
    }
    let messages = object
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| "`messages` must stay an array".to_string())?;
    if messages.is_empty() {
        return Err("`messages` must not be empty".to_string());
    }
    validate_message_roles(messages)?;
    validate_tool_pairing(messages)?;
    validate_tool_names(messages, object.get("tools"))
}

/// System messages lead, and appear before any other role.
fn validate_message_roles(messages: &[Value]) -> Result<(), String> {
    let mut seen_other = false;
    for message in messages {
        match message.get("role").and_then(Value::as_str) {
            Some("system") if seen_other => {
                return Err("system messages must stay at the head of `messages`".to_string());
            }
            Some("system") => {}
            Some(_) => seen_other = true,
            None => return Err("every message needs a `role`".to_string()),
        }
    }
    Ok(())
}

/// Every assistant tool call has a matching tool result and vice versa.
fn validate_tool_pairing(messages: &[Value]) -> Result<(), String> {
    let mut pending: Vec<String> = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        match message.get("role").and_then(Value::as_str) {
            Some("assistant") => {
                let Some(calls) = message.get("tool_calls").and_then(Value::as_array) else {
                    continue;
                };
                for call in calls {
                    let Some(id) = call.get("id").and_then(Value::as_str) else {
                        return Err(format!(
                            "assistant message {index} has a tool call without an id"
                        ));
                    };
                    pending.push(id.to_string());
                }
            }
            Some("tool") => {
                let Some(id) = message.get("tool_call_id").and_then(Value::as_str) else {
                    return Err(format!("tool message {index} has no `tool_call_id`"));
                };
                match pending.iter().position(|open| open == id) {
                    Some(position) => {
                        pending.remove(position);
                    }
                    None => {
                        return Err(format!(
                            "tool result `{id}` at message {index} has no preceding tool call"
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(open) = pending.first() {
        return Err(format!(
            "tool call `{open}` has no matching result; tool calls and results must stay paired"
        ));
    }
    Ok(())
}

/// Tool calls may only name tools the request declares.
fn validate_tool_names(messages: &[Value], tools: Option<&Value>) -> Result<(), String> {
    let declared: Vec<&str> = tools
        .and_then(Value::as_array)
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| {
                    tool.get("name").and_then(Value::as_str).or_else(|| {
                        tool.get("function")
                            .and_then(|function| function.get("name"))
                            .and_then(Value::as_str)
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    if declared.is_empty() {
        // No tool declarations: a request without `tools` must not carry calls.
        for message in messages {
            if message
                .get("tool_calls")
                .and_then(Value::as_array)
                .is_some()
            {
                return Err("a request without `tools` must not carry tool calls".to_string());
            }
        }
        return Ok(());
    }
    for message in messages {
        let Some(calls) = message.get("tool_calls").and_then(Value::as_array) else {
            continue;
        };
        for call in calls {
            let Some(name) = call
                .get("function")
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str)
            else {
                return Err("every tool call needs a function name".to_string());
            };
            if !declared.contains(&name) {
                return Err(format!(
                    "tool call names `{name}`, which the request does not declare"
                ));
            }
        }
    }
    Ok(())
}

/// Whether a message is a system message (used by callers that need the
/// role check without parsing the whole message).
pub fn is_system(message: &Message) -> bool {
    message.role == MessageRole::System
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request_json() -> Value {
        json!({
            "profile_id": "p1",
            "messages": [
                {"role": "system", "content": {"Text": "sys"}},
                {"role": "user", "content": {"Text": "hi"}}
            ]
        })
    }

    #[test]
    fn valid_body_passes() {
        assert!(validate_request_body(&request_json(), "p1").is_ok());
    }

    #[test]
    fn empty_messages_are_rejected() {
        let body = json!({"profile_id": "p1", "messages": []});
        assert!(validate_request_body(&body, "p1")
            .unwrap_err()
            .contains("empty"));
    }

    #[test]
    fn system_message_moved_down_is_rejected() {
        let body = json!({
            "profile_id": "p1",
            "messages": [
                {"role": "user", "content": {"Text": "hi"}},
                {"role": "system", "content": {"Text": "sys"}}
            ]
        });
        assert!(validate_request_body(&body, "p1")
            .unwrap_err()
            .contains("head"));
    }

    #[test]
    fn profile_rewrite_is_rejected() {
        let body = json!({"profile_id": "p2", "messages": [{"role": "user"}]});
        assert!(validate_request_body(&body, "p1")
            .unwrap_err()
            .contains("profile_id"));
    }

    #[test]
    fn unpaired_tool_call_is_rejected() {
        let body = json!({
            "profile_id": "p1",
            "tools": [{"name": "read_file"}],
            "messages": [
                {"role": "user", "content": {"Text": "hi"}},
                {"role": "assistant", "tool_calls": [
                    {"id": "c1", "function": {"name": "read_file", "arguments": "{}"}}
                ]}
            ]
        });
        assert!(validate_request_body(&body, "p1")
            .unwrap_err()
            .contains("no matching result"));
    }

    #[test]
    fn orphan_tool_result_is_rejected() {
        let body = json!({
            "profile_id": "p1",
            "messages": [
                {"role": "user"},
                {"role": "tool", "tool_call_id": "gone", "content": {"Text": "x"}}
            ]
        });
        assert!(validate_request_body(&body, "p1")
            .unwrap_err()
            .contains("no preceding tool call"));
    }

    #[test]
    fn undeclared_tool_name_is_rejected() {
        let body = json!({
            "profile_id": "p1",
            "tools": [{"name": "read_file"}],
            "messages": [
                {"role": "user"},
                {"role": "assistant", "tool_calls": [
                    {"id": "c1", "function": {"name": "shell", "arguments": "{}"}}
                ]},
                {"role": "tool", "tool_call_id": "c1", "content": {"Text": "x"}}
            ]
        });
        assert!(validate_request_body(&body, "p1")
            .unwrap_err()
            .contains("does not declare"));
    }

    #[tokio::test]
    async fn empty_chain_borrows_the_original_request() {
        let request = LlmRequest {
            profile_id: "p1".into(),
            messages: vec![Message::user_text("hi".into())],
            parameters: None,
            generation: None,
            tools: None,
            tool_call_protocol: None,
            locked_tool_call_protocol: None,
            violation_policy: None,
            execution_id: None,
            stream: None,
            dead_loop_detection: None,
            protocol_auto_converted: None,
            timeout_ms: None,
            prompt_caching: None,
            token_estimation: None,
            cached_content: None,
            max_retries: None,
            retry_delay_ms: None,
            extra_headers: None,
            conversation: None,
        };
        let (run, applied) = apply_request(
            &MiddlewareChain::none(),
            MiddlewarePurpose::Chat,
            0,
            &request,
        )
        .await;
        assert!(!applied);
        assert!(matches!(run, Cow::Borrowed(_)));
    }
}
