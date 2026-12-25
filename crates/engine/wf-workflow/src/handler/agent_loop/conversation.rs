//! Loop-boundary conversation I/O: collect the inbound history from the node
//! config and message contexts, normalize it to this loop's target exposure,
//! and export the final conversation back to the declared output contexts.
//!
//! Compression ownership: the inner agent session owns compression for the
//! copied content while the loop runs. The outer variable-map arrays are
//! frozen sources during the run — the loop never emits for them — and only
//! re-emit after export bumps their versions with the final conversation.

use serde_json::Value;

use wf_execution_shared::context::NodeExecutionContext;
use wf_tools::registry::ToolRegistry;
use wf_types::message::Message;

use crate::message_context;

/// Collect the initial conversation: inline `conversation` messages plus all
/// messages from the named contexts listed in `message_inputs`. Each entry
/// may set `include_history` to read the archived plus active merge instead
/// of the active view only, so repeated handoffs keep earlier rounds
/// visible. Stale tool announcements are stripped downstream; formal
/// activation and interception flow through workflow variables into the
/// coordinator merged notice. Volatile tail lifecycle belongs downstream:
/// exposure normalization and prompt assembly drop stale tails before the
/// fresh tail is assembled.
pub(crate) fn collect_initial_conversation(ctx: &NodeExecutionContext) -> Vec<Message> {
    let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
    let mut conversation: Vec<Message> = Vec::new();

    if let Some(inline) = config.get("conversation").and_then(|v| v.as_array()) {
        for msg in inline {
            if let Ok(m) = serde_json::from_value(msg.clone()) {
                conversation.push(m);
            }
        }
    }

    if let Some(inputs) = config.get("message_inputs").and_then(|v| v.as_array()) {
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        for entry in inputs {
            let source = entry.get("source_context_id").and_then(|v| v.as_str());
            if let Some(source) = source {
                if !seen.insert(source.to_string()) {
                    continue;
                }
                conversation.extend(message_context::get_context_selected(
                    &ctx.variables,
                    source,
                    message_context::message_input_includes_history(entry),
                ));
            }
        }
    }

    // Clear-then-write: stale tool announcements never survive a loop
    // boundary. Formal activation still flows through the activated-tool
    // variables into the merged loop-entry notice, and interception
    // through the blocked-tool variables read by the handler.
    wf_execution_shared::agent_prompt::strip_tool_announcements(conversation)
}

/// Target-exposure inputs for one loop-boundary normalization: which tools
/// this loop exposes and how history must be rewritten to match.
/// `available_is_unset` preserves the unset versus explicit-empty
/// distinction that a plain empty slice would otherwise erase.
pub(crate) struct TargetExposure<'a> {
    pub registry: Option<&'a ToolRegistry>,
    pub available: &'a [String],
    pub available_is_unset: bool,
    pub initial: &'a [String],
    pub discoverable: &'a [String],
    pub hidden: &'a [String],
    pub enable_general_tool: Option<bool>,
    pub activated: &'a [String],
}

/// Normalize an inbound conversation to this loop's target exposure.
///
/// Upstream loops archived history in their own bucket shapes (a direct call
/// where this loop only discovers the tool, or a `general` wrap where this
/// loop exposes it directly). Rewriting once at the boundary keeps the new
/// schema and the replayed history consistent; stored archives stay verbatim
/// and the runtime gates remain authoritative over what may execute.
/// Without a tool registry there is nothing to resolve against, so the
/// conversation passes through unchanged.
///
/// Exposure overrides are intentionally empty here, matching the coordinator's
/// entity-build normalization and the per-turn resolution (no producer wires
/// overrides yet, so all three read the same empty source and cannot drift).
/// Thread a real overrides source through all three sites when one appears.
/// The coordinator re-normalizes idempotently at entity build, which is what
/// covers `call_agent` sub-agent inputs that never pass through this handler.
pub(crate) fn normalize_conversation_for_target(
    conversation: Vec<Message>,
    exposure: &TargetExposure<'_>,
) -> Vec<Message> {
    let TargetExposure {
        registry,
        available,
        available_is_unset,
        initial,
        discoverable,
        hidden,
        enable_general_tool,
        activated,
    } = exposure;
    let Some(registry) = registry else {
        return wf_execution_shared::agent_prompt::strip_tool_announcements(
            wf_execution_shared::agent_prompt::strip_dynamic_context_messages(conversation),
        );
    };
    let conversation = wf_execution_shared::agent_prompt::strip_tool_announcements(
        wf_execution_shared::agent_prompt::strip_dynamic_context_messages(conversation),
    );
    // Explicit pure chat run exposes no tools: skip resolution instead of
    // resolving an empty pool to all registered tools.
    if wf_tools::tool_exposure::is_explicit_no_tools_option(
        if *available_is_unset {
            None
        } else {
            Some(*available)
        },
        initial,
        discoverable,
    ) {
        return conversation;
    }
    let activated_tools: std::collections::HashSet<String> = activated.iter().cloned().collect();
    let pool = if *available_is_unset {
        wf_tools::AvailablePool::Unset
    } else {
        wf_tools::AvailablePool::Explicit(available)
    };
    let resolution = wf_tools::resolve_tool_exposure(wf_tools::ExposureInput {
        registry,
        available: pool,
        initial_names: initial,
        discoverable_names: discoverable,
        hidden_names: hidden,
        enable_general_tool: *enable_general_tool,
        activated_tools: &activated_tools,
        exposure_overrides: &std::collections::HashMap::new(),
        tool_cap: None,
    });
    wf_tools::general_history::normalize_history_for_exposure(&conversation, &resolution)
}

/// Completion payload carried by the last `attempt_completion` tool call in
/// a finished conversation: an optional delivery text plus optional workflow
/// variable writes. The arguments arrive as a JSON string encoding an object
/// with `result` and `variables` fields, matching the tool definition.
/// Malformed arguments yield no payload so the caller keeps the previous
/// output instead of failing the node on model-generated JSON noise.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct CompletionPayload {
    pub result: Option<String>,
    pub variables: Vec<(String, Value)>,
}

/// Scan the finished conversation in reverse for the last `attempt_completion`
/// call and decode its arguments. The reverse scan keeps the final verdict
/// when a run called the tool more than once; a missing or malformed call
/// yields an empty payload.
pub(crate) fn extract_completion(conversation: &[Message]) -> CompletionPayload {
    for message in conversation.iter().rev() {
        let Some(calls) = message.tool_calls.as_ref() else {
            continue;
        };
        for call in calls.iter().rev() {
            if call.function.name != "attempt_completion" {
                continue;
            }
            return decode_completion_arguments(&call.function.arguments);
        }
    }
    CompletionPayload::default()
}

fn decode_completion_arguments(arguments: &str) -> CompletionPayload {
    let parsed: Value = match serde_json::from_str(arguments) {
        Ok(v) => v,
        Err(_) => return CompletionPayload::default(),
    };
    let mut payload = CompletionPayload::default();
    if let Some(result) = parsed.get("result") {
        if let Some(text) = result.as_str() {
            if !text.is_empty() {
                payload.result = Some(text.to_string());
            }
        } else if !result.is_null() {
            payload.result = Some(result.to_string());
        }
    }
    if let Some(vars) = parsed.get("variables") {
        if let Some(map) = vars.as_object() {
            for (key, value) in map {
                if key.is_empty() {
                    continue;
                }
                payload.variables.push((key.clone(), value.clone()));
            }
        }
    }
    payload
}

/// Export the final conversation to the target contexts declared in
/// `message_outputs`. Each entry may set `output_mode` to `append` to keep
/// earlier rounds in the active view; the default `replace` archives the
/// previous active view first. The export bumps the target array versions,
/// so the outer arrays resume compression ownership here; the inner session
/// must no longer emit for the exported content after this point.
pub(crate) fn export_conversation(ctx: &NodeExecutionContext, conversation: &[Message]) {
    let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
    if let Some(outputs) = config.get("message_outputs").and_then(|v| v.as_array()) {
        for entry in outputs {
            let target = entry.get("target_context_id").and_then(|v| v.as_str());
            if let Some(target) = target {
                message_context::write_context_selected(
                    &ctx.variables,
                    target,
                    conversation.to_vec(),
                    message_context::message_output_is_append(entry),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::node::StaticNodeType;

    #[test]
    fn collects_conversation_from_contexts() {
        let vars = std::sync::Arc::new(dashmap::DashMap::new());
        message_context::append_context(
            &vars,
            "chat",
            vec![Message {
                id: wf_common::generate_id(),
                role: wf_types::message::MessageRole::User,
                content: wf_types::message::MessageContentValue::Text("hi".to_string()),
                timestamp: wf_common::now(),
                tool_call_id: None,
                tool_name: None,
                tool_calls: None,
                thinking: None,
                thinking_signature: None,
                metadata: None,
            }],
        );
        let ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "agent".to_string(),
            StaticNodeType::AgentLoop,
            Value::Null,
            vars,
        )
        .with_node_config(serde_json::json!({
            "message_inputs": [{"source_context_id": "chat"}]
        }));
        let conversation = collect_initial_conversation(&ctx);
        assert_eq!(conversation.len(), 1);
    }

    fn test_message(text: &str) -> Message {
        Message {
            id: wf_common::generate_id(),
            role: wf_types::message::MessageRole::User,
            content: wf_types::message::MessageContentValue::Text(text.to_string()),
            timestamp: wf_common::now(),
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }
    }

    #[test]
    fn handoff_input_merges_history_only_when_requested() {
        let vars = std::sync::Arc::new(dashmap::DashMap::new());
        message_context::append_context(&vars, "sender", vec![test_message("first")]);
        message_context::register_context(&vars, "sender", vec![test_message("second")]);
        let active_ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "agent".to_string(),
            StaticNodeType::AgentLoop,
            Value::Null,
            vars.clone(),
        )
        .with_node_config(serde_json::json!({
            "message_inputs": [{"source_context_id": "sender"}]
        }));
        assert_eq!(collect_initial_conversation(&active_ctx).len(), 1);
        let history_ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "agent".to_string(),
            StaticNodeType::AgentLoop,
            Value::Null,
            vars,
        )
        .with_node_config(serde_json::json!({
            "message_inputs": [{"source_context_id": "sender", "include_history": true}]
        }));
        assert_eq!(collect_initial_conversation(&history_ctx).len(), 2);
    }

    #[test]
    fn duplicate_source_inputs_are_collected_once() {
        let vars = std::sync::Arc::new(dashmap::DashMap::new());
        message_context::append_context(&vars, "chat", vec![test_message("hi")]);
        let ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "agent".to_string(),
            StaticNodeType::AgentLoop,
            Value::Null,
            vars,
        )
        .with_node_config(serde_json::json!({
            "message_inputs": [
                {"source_context_id": "chat"},
                {"source_context_id": "chat"}
            ]
        }));
        assert_eq!(collect_initial_conversation(&ctx).len(), 1);
    }

    #[test]
    fn handoff_export_appends_when_requested() {
        let vars = std::sync::Arc::new(dashmap::DashMap::new());
        let ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "agent".to_string(),
            StaticNodeType::AgentLoop,
            Value::Null,
            vars.clone(),
        )
        .with_node_config(serde_json::json!({
            "message_outputs": [{"target_context_id": "shared", "output_mode": "append"}]
        }));
        export_conversation(&ctx, &[test_message("first")]);
        export_conversation(&ctx, &[test_message("second")]);
        assert_eq!(message_context::get_context(&vars, "shared").len(), 2);
    }

    fn completion_message(arguments: &str) -> Message {
        let mut msg = test_message("");
        msg.role = wf_types::message::MessageRole::Assistant;
        msg.tool_calls = Some(vec![wf_types::message::LlmToolCall {
            id: "call-1".to_string(),
            r#type: "function".to_string(),
            call_id: None,
            thought_signature: None,
            function: wf_types::message::LlmFunctionCall {
                name: "attempt_completion".to_string(),
                arguments: arguments.to_string(),
            },
        }]);
        msg
    }

    #[test]
    fn completion_extracts_result_and_variables() {
        let conversation = vec![completion_message(
            r#"{"result":"delivery","variables":{"needs_revision":true,"handoff_feedback":"fix it"}}"#,
        )];
        let payload = extract_completion(&conversation);
        assert_eq!(payload.result.as_deref(), Some("delivery"));
        assert_eq!(payload.variables.len(), 2);
    }

    #[test]
    fn completion_prefers_last_call_and_tolerates_malformed() {
        let conversation = vec![
            completion_message(r#"{"result":"first"}"#),
            completion_message("not-json"),
        ];
        assert!(extract_completion(&conversation).result.is_none());
        let conversation = vec![
            completion_message(r#"{"result":"first"}"#),
            completion_message(r#"{"result":"second","variables":{"a":1}}"#),
        ];
        let payload = extract_completion(&conversation);
        assert_eq!(payload.result.as_deref(), Some("second"));
        assert_eq!(payload.variables.len(), 1);
    }

    #[test]
    fn completion_ignores_empty_result_and_non_object_variables() {
        let conversation = vec![completion_message(r#"{"result":"","variables":"oops"}"#)];
        let payload = extract_completion(&conversation);
        assert!(payload.result.is_none());
        assert!(payload.variables.is_empty());
        assert!(extract_completion(&[test_message("plain")])
            .variables
            .is_empty());
    }
}
