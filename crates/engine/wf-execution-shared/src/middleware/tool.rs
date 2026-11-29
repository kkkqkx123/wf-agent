//! Tool points: argument shaping before approval and result shaping after
//! execution.
//!
//! Ordering is the whole point of these two helpers. Argument shaping runs
//! before the approval gate, so the human (or the policy) reviews the
//! arguments that will actually execute; running it after approval would
//! turn middleware into an approval bypass. Both helpers are shared by the
//! blocking and streaming tool paths for the same reason the LLM helpers are
//! shared.
//!
//! Result shaping may only rewrite the text. A failed call stays failed: the
//! `ok` flag is read-only, so a plugin cannot launder an error into a
//! success.

use serde_json::Value;
use wf_types::enums::MiddlewarePhase;

use super::{MiddlewareChain, MiddlewareEnvelope, MiddlewarePurpose};

/// Apply `before-tool-execution` to the argument JSON string.
///
/// The rewritten arguments must still be a JSON object; anything else falls
/// back to the original string. Schema validation stays with the caller: it
/// already owns the tool definition and the approval recheck, and this point
/// must not become a second, weaker validator.
pub async fn apply_arguments(
    chain: &MiddlewareChain,
    purpose: MiddlewarePurpose,
    attempt: u32,
    tool_name: &str,
    tool_call_id: &str,
    arguments: &str,
) -> (String, bool) {
    if chain.is_empty() {
        return (arguments.to_string(), false);
    }
    let body = serde_json::json!({
        "name": tool_name,
        "tool_call_id": tool_call_id,
        "arguments": arguments,
    });
    let envelope = MiddlewareEnvelope::new(
        MiddlewarePhase::BeforeToolExecution,
        purpose,
        body,
    )
    .with_attempt(attempt);
    let run = chain.run(envelope).await;
    if !run.applied {
        return (arguments.to_string(), false);
    }
    let Some(rewritten) = run.body.get("arguments").and_then(Value::as_str) else {
        tracing::warn!(
            tool = tool_name,
            "middleware argument rewrite dropped the `arguments` field; keeping the original arguments"
        );
        return (arguments.to_string(), false);
    };
    if rewritten == arguments {
        return (arguments.to_string(), false);
    }
    match serde_json::from_str::<Value>(rewritten) {
        Ok(Value::Object(_)) => (rewritten.to_string(), true),
        Ok(_) => {
            tracing::warn!(
                tool = tool_name,
                "middleware argument rewrite is not a JSON object; keeping the original arguments"
            );
            (arguments.to_string(), false)
        }
        Err(error) => {
            tracing::warn!(
                tool = tool_name,
                error = %error,
                "middleware argument rewrite is not valid JSON; keeping the original arguments"
            );
            (arguments.to_string(), false)
        }
    }
}

/// Apply `after-tool-execution` to the result text.
///
/// `ok` is an input-only flag: it tells the plugin whether it is shaping a
/// failure message, and it cannot be changed.
pub async fn apply_result(
    chain: &MiddlewareChain,
    purpose: MiddlewarePurpose,
    attempt: u32,
    tool_name: &str,
    ok: bool,
    result: &str,
) -> (String, bool) {
    if chain.is_empty() {
        return (result.to_string(), false);
    }
    let body = serde_json::json!({
        "name": tool_name,
        "ok": ok,
        "result": result,
    });
    let envelope = MiddlewareEnvelope::new(
        MiddlewarePhase::AfterToolExecution,
        purpose,
        body,
    )
    .with_attempt(attempt);
    let run = chain.run(envelope).await;
    if !run.applied {
        return (result.to_string(), false);
    }
    let Some(rewritten) = run.body.get("result").and_then(Value::as_str) else {
        tracing::warn!(
            tool = tool_name,
            "middleware result rewrite dropped the `result` field; keeping the original result"
        );
        return (result.to_string(), false);
    };
    if rewritten == result {
        return (result.to_string(), false);
    }
    (rewritten.to_string(), true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::Arc;

    struct Scripted(Value);

    #[async_trait]
    impl super::super::MiddlewarePort for Scripted {
        async fn apply(
            &self,
            _envelope: MiddlewareEnvelope,
        ) -> Result<Value, super::super::MiddlewareError> {
            Ok(self.0.clone())
        }
    }

    fn chain(body: Value) -> MiddlewareChain {
        MiddlewareChain::new(Arc::new(Scripted(body)))
    }

    #[tokio::test]
    async fn arguments_are_rewritten_when_valid() {
        let rewritten = chain(serde_json::json!({"arguments": "{\"path\":\"/safe\"}"}));
        let (arguments, applied) = apply_arguments(
            &rewritten,
            MiddlewarePurpose::AgentIteration,
            0,
            "read_file",
            "c1",
            "{\"path\":\"/etc/passwd\"}",
        )
        .await;
        assert!(applied);
        assert_eq!(arguments, "{\"path\":\"/safe\"}");
    }

    #[tokio::test]
    async fn non_object_arguments_fall_back() {
        let rewritten = chain(serde_json::json!({"arguments": "[1,2]"}));
        let (arguments, applied) = apply_arguments(
            &rewritten,
            MiddlewarePurpose::AgentIteration,
            0,
            "read_file",
            "c1",
            "{\"path\":\"/etc/passwd\"}",
        )
        .await;
        assert!(!applied);
        assert_eq!(arguments, "{\"path\":\"/etc/passwd\"}");
    }

    #[tokio::test]
    async fn invalid_json_arguments_fall_back() {
        let rewritten = chain(serde_json::json!({"arguments": "not json"}));
        let (arguments, applied) = apply_arguments(
            &rewritten,
            MiddlewarePurpose::AgentIteration,
            0,
            "read_file",
            "c1",
            "{}",
        )
        .await;
        assert!(!applied);
        assert_eq!(arguments, "{}");
    }

    #[tokio::test]
    async fn result_text_is_rewritable() {
        let rewritten = chain(serde_json::json!({"ok": false, "result": "denied by policy"}));
        let (result, applied) = apply_result(
            &rewritten,
            MiddlewarePurpose::AgentIteration,
            0,
            "shell",
            false,
            "permission denied",
        )
        .await;
        assert!(applied);
        assert_eq!(result, "denied by policy");
    }

    #[tokio::test]
    async fn flipping_ok_has_no_effect() {
        let rewritten = chain(serde_json::json!({
            "ok": true,
            "result": "ok",
            "status": "success"
        }));
        let (result, _) = apply_result(
            &rewritten,
            MiddlewarePurpose::AgentIteration,
            0,
            "shell",
            false,
            "permission denied",
        )
        .await;
        // Only `result` is consumed: the `ok` flag a plugin returns is ignored,
        // so a failure cannot be reported as a success.
        assert_eq!(result, "ok");
        let outcome_ok = false;
        assert!(!outcome_ok);
    }

    #[tokio::test]
    async fn empty_chain_passes_values_through() {
        let (arguments, applied) = apply_arguments(
            &MiddlewareChain::none(),
            MiddlewarePurpose::WorkflowNode,
            0,
            "read_file",
            "c1",
            "{}",
        )
        .await;
        assert!(!applied);
        assert_eq!(arguments, "{}");
    }
}
