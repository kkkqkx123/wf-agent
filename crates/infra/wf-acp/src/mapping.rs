//! Folding of ACP session updates into wf execution stream events and a
//! per-turn accumulator. Unknown and not-yet-surfaced update variants are
//! retained raw and forwarded as engine custom events, never dropped.

use agent_client_protocol::v1::schema as v1;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use wf_types::events::{BaseEvent, EventType, ExecutionStreamEvent};
use wf_types::tool::acp_connection::{AcpToolCallInfo, AcpUsageInfo};

/// Upper bound on raw wire updates retained per turn. Updates past the
/// ceiling are dropped from the raw trace and the truncation flag is set
/// so consumers can tell a complete trace from a bounded one.
pub const MAX_RAW_UPDATES: usize = 256;

/// Accumulates one prompt turn (or one load replay) for a session.
#[derive(Debug, Default)]
pub struct TurnFold {
    pub text: String,
    pub thought_text: String,
    pub user_text: String,
    /// Tool calls in first-seen order.
    pub tool_order: Vec<String>,
    pub tools: HashMap<String, AcpToolCallInfo>,
    ended_tools: HashSet<String>,
    seen_subagents: HashSet<String>,
    pub usage: Option<AcpUsageInfo>,
    /// Every update received up to `MAX_RAW_UPDATES`, in wire form,
    /// including variants with no dedicated wf event.
    pub raw_updates: Vec<Value>,
    pub raw_updates_truncated: bool,
}

impl TurnFold {
    pub fn reset(&mut self) {
        *self = TurnFold::default();
    }

    pub fn tool_calls(&self) -> Vec<AcpToolCallInfo> {
        self.tool_order
            .iter()
            .filter_map(|id| self.tools.get(id))
            .cloned()
            .collect()
    }

    /// Close tool calls that are still pending or in progress when the
    /// turn ends. Emits one terminal event per unfinished call so event
    /// consumers never see a `ToolStart` without a matching `ToolEnd`.
    pub fn finalize_pending(&mut self, out: &mut Vec<ExecutionStreamEvent>, cancelled: bool) {
        let ids: Vec<String> = self.tool_order.clone();
        for id in ids {
            let Some(info) = self.tools.get_mut(&id) else {
                continue;
            };
            if self.ended_tools.contains(&id) {
                continue;
            }
            info.status = if cancelled {
                "cancelled".to_string()
            } else {
                "failed".to_string()
            };
            if info.result_text.is_empty() {
                info.result_text = if cancelled {
                    "tool call cancelled before completion".to_string()
                } else {
                    "tool call did not complete before the turn ended".to_string()
                };
            }
            let info = info.clone();
            emit_tool_end(self, &info, out);
        }
    }
}

pub(crate) fn tool_kind_word(kind: &v1::ToolKind) -> String {
    match kind {
        v1::ToolKind::Read => "read".to_string(),
        v1::ToolKind::Edit => "edit".to_string(),
        v1::ToolKind::Delete => "delete".to_string(),
        v1::ToolKind::Move => "move".to_string(),
        v1::ToolKind::Search => "search".to_string(),
        v1::ToolKind::Execute => "execute".to_string(),
        v1::ToolKind::Think => "think".to_string(),
        v1::ToolKind::Fetch => "fetch".to_string(),
        v1::ToolKind::SwitchMode => "switch_mode".to_string(),
        _ => "other".to_string(),
    }
}

pub fn tool_status_word(status: &v1::ToolCallStatus) -> &'static str {
    match status {
        v1::ToolCallStatus::Pending => "pending",
        v1::ToolCallStatus::InProgress => "in_progress",
        v1::ToolCallStatus::Completed => "completed",
        v1::ToolCallStatus::Failed => "failed",
        _ => "unknown",
    }
}

pub fn permission_kind_word(kind: &v1::PermissionOptionKind) -> &'static str {
    match kind {
        v1::PermissionOptionKind::AllowOnce => "allow_once",
        v1::PermissionOptionKind::AllowAlways => "allow_always",
        v1::PermissionOptionKind::RejectOnce => "reject_once",
        v1::PermissionOptionKind::RejectAlways => "reject_always",
        _ => "unknown",
    }
}

fn content_text(block: &v1::ContentBlock) -> Option<String> {
    match block {
        v1::ContentBlock::Text(text) => Some(text.text.clone()),
        _ => None,
    }
}

fn tool_content_text(content: &[v1::ToolCallContent]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for item in content {
        match item {
            v1::ToolCallContent::Content(inner) => {
                if let Some(text) = content_text(&inner.content) {
                    parts.push(text);
                }
            }
            v1::ToolCallContent::Diff(diff) => {
                parts.push(format!("{}: {}", diff.path.display(), diff.new_text));
            }
            v1::ToolCallContent::Terminal(terminal) => {
                parts.push(format!("[terminal {}]", terminal.terminal_id.0));
            }
            v1::ToolCallContent::Session(session) => {
                parts.push(format!("[session {}]", session.session_id.0));
            }
            _ => {}
        }
    }
    parts.join("\n")
}

fn raw_to_text(value: &Option<serde_json::Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

fn custom_event(kind: &str, raw: Value) -> ExecutionStreamEvent {
    let mut metadata = wf_types::Metadata::new();
    metadata.insert("kind".to_string(), Value::String(kind.to_string()));
    metadata.insert("raw".to_string(), raw);
    ExecutionStreamEvent::Engine(BaseEvent {
        id: wf_common::generate_id(),
        r#type: EventType::NodeCustomEvent,
        timestamp: wf_common::now(),
        event_name: Some("acp.session_update".to_string()),
        workflow_id: None,
        execution_id: None,
        agent_loop_id: None,
        metadata: Some(metadata),
    })
}

/// Apply one session update to the fold, appending any wf events to `out`.
pub fn apply_update(
    fold: &mut TurnFold,
    update: &v1::SessionUpdate,
    out: &mut Vec<ExecutionStreamEvent>,
) {
    let raw = serde_json::to_value(update).unwrap_or(Value::Null);
    if fold.raw_updates.len() < MAX_RAW_UPDATES {
        fold.raw_updates.push(raw.clone());
    } else {
        fold.raw_updates_truncated = true;
    }

    match update {
        v1::SessionUpdate::AgentMessageChunk(chunk) => {
            if let Some(text) = content_text(&chunk.content) {
                fold.text.push_str(&text);
                out.push(ExecutionStreamEvent::LlmDelta { content: text });
            }
        }
        v1::SessionUpdate::AgentThoughtChunk(chunk) => {
            if let Some(text) = content_text(&chunk.content) {
                fold.thought_text.push_str(&text);
                out.push(ExecutionStreamEvent::ReasoningDelta { content: text });
            }
        }
        v1::SessionUpdate::UserMessageChunk(chunk) => {
            if let Some(text) = content_text(&chunk.content) {
                fold.user_text.push_str(&text);
            }
        }
        v1::SessionUpdate::ToolCall(call) => {
            apply_tool_call(fold, call, out);
        }
        v1::SessionUpdate::ToolCallUpdate(update) => {
            apply_tool_call_update(fold, update, out);
        }
        v1::SessionUpdate::UsageUpdate(usage) => {
            // Usage event policy for stable v1: usage_update carries context
            // occupancy and cost only; per-call token counts live behind an
            // unstable feature and are not read here. This layer therefore
            // never fabricates a token-count Usage event; the values stay on
            // the turn fold and in the raw update trace.
            let mut info = fold.usage.clone().unwrap_or_default();
            info.context_used = Some(usage.used);
            info.context_size = Some(usage.size);
            if let Some(cost) = &usage.cost {
                info.cost = Some(cost.amount);
            }
            fold.usage = Some(info);
        }
        v1::SessionUpdate::SubagentUpdate(subagent) => {
            apply_subagent_update(fold, subagent, out);
        }
        other => {
            let kind = match other {
                v1::SessionUpdate::Plan(_) => "plan",
                v1::SessionUpdate::PlanUpdate(_) => "plan_update",
                v1::SessionUpdate::PlanRemoved(_) => "plan_removed",
                v1::SessionUpdate::AvailableCommandsUpdate(_) => "available_commands_update",
                v1::SessionUpdate::CurrentModeUpdate(_) => "current_mode_update",
                v1::SessionUpdate::ConfigOptionUpdate(_) => "config_option_update",
                v1::SessionUpdate::SessionInfoUpdate(_) => "session_info_update",
                v1::SessionUpdate::Notice(_) => "notice",
                v1::SessionUpdate::CompactionUpdate(_) => "compaction_update",
                v1::SessionUpdate::CompactionSummaryChunk(_) => "compaction_summary_chunk",
                _ => "other",
            };
            out.push(custom_event(kind, raw));
        }
    }
}

fn emit_tool_end(fold: &mut TurnFold, info: &AcpToolCallInfo, out: &mut Vec<ExecutionStreamEvent>) {
    if !fold.ended_tools.insert(info.tool_call_id.clone()) {
        return;
    }
    let success = info.status == "completed";
    let result = if info.result_text.is_empty() {
        raw_to_text(&info.raw_output)
    } else {
        info.result_text.clone()
    };
    let error_code = match info.status.as_str() {
        "completed" => None,
        "cancelled" => Some("external_tool_cancelled".to_string()),
        _ => Some("external_tool_failed".to_string()),
    };
    out.push(ExecutionStreamEvent::ToolEnd {
        tool_call_id: info.tool_call_id.clone(),
        tool_name: info.name.clone().unwrap_or_else(|| info.title.clone()),
        success,
        result: result.clone(),
        error: if success { None } else { Some(result) },
        error_code,
        display: None,
        background: None,
    });
}

fn apply_tool_call(fold: &mut TurnFold, call: &v1::ToolCall, out: &mut Vec<ExecutionStreamEvent>) {
    let id = call.tool_call_id.0.to_string();
    let info = AcpToolCallInfo {
        tool_call_id: id.clone(),
        title: call.title.clone(),
        name: call.name.clone(),
        kind: Some(tool_kind_word(&call.kind)),
        status: tool_status_word(&call.status).to_string(),
        raw_input: call.raw_input.clone(),
        raw_output: call.raw_output.clone(),
        result_text: tool_content_text(&call.content),
    };
    if !fold.tools.contains_key(&id) {
        fold.tool_order.push(id.clone());
        out.push(ExecutionStreamEvent::ToolStart {
            tool_call_id: id.clone(),
            tool_name: info.name.clone().unwrap_or_else(|| info.title.clone()),
        });
    }
    fold.tools.insert(id, info.clone());
    if info.status == "completed" || info.status == "failed" {
        emit_tool_end(fold, &info, out);
    }
}

fn apply_tool_call_update(
    fold: &mut TurnFold,
    update: &v1::ToolCallUpdate,
    out: &mut Vec<ExecutionStreamEvent>,
) {
    let id = update.tool_call_id.0.to_string();
    let fields = &update.fields;
    let mut info = fold
        .tools
        .get(&id)
        .cloned()
        .unwrap_or_else(|| AcpToolCallInfo {
            tool_call_id: id.clone(),
            title: fields.title.clone().unwrap_or_else(|| id.clone()),
            name: fields.name.clone(),
            kind: fields.kind.as_ref().map(tool_kind_word),
            status: "pending".to_string(),
            raw_input: None,
            raw_output: None,
            result_text: String::new(),
        });
    if !fold.tools.contains_key(&id) {
        fold.tool_order.push(id.clone());
        out.push(ExecutionStreamEvent::ToolStart {
            tool_call_id: id.clone(),
            tool_name: info.name.clone().unwrap_or_else(|| info.title.clone()),
        });
    }
    if let Some(kind) = &fields.kind {
        info.kind = Some(tool_kind_word(kind));
    }
    if let Some(status) = &fields.status {
        info.status = tool_status_word(status).to_string();
    }
    if let Some(title) = &fields.title {
        info.title = title.clone();
    }
    if fields.name.is_some() {
        info.name = fields.name.clone();
    }
    if let Some(content) = &fields.content {
        info.result_text = tool_content_text(content);
    }
    if fields.raw_input.is_some() {
        info.raw_input = fields.raw_input.clone();
    }
    if fields.raw_output.is_some() {
        info.raw_output = fields.raw_output.clone();
    }
    fold.tools.insert(id, info.clone());
    if info.status == "completed" || info.status == "failed" {
        emit_tool_end(fold, &info, out);
    }
}

fn apply_subagent_update(
    fold: &mut TurnFold,
    subagent: &v1::SubagentUpdate,
    out: &mut Vec<ExecutionStreamEvent>,
) {
    use agent_client_protocol::schema::MaybeUndefined;

    let id = subagent.session_id.0.to_string();
    let title = match &subagent.title {
        MaybeUndefined::Value(title) => title.clone(),
        _ => id.clone(),
    };
    let first_seen = fold.seen_subagents.insert(id.clone());
    let state = match &subagent.state {
        MaybeUndefined::Value(state) => Some(state.clone()),
        _ => None,
    };
    match &state {
        Some(v1::StateUpdate::Idle(idle)) => {
            if first_seen {
                out.push(ExecutionStreamEvent::SubAgentStarted {
                    id: id.clone(),
                    name: title.clone(),
                    tool_call_id: None,
                    depth: None,
                    preview: None,
                    background: None,
                });
            }
            let cancelled = idle
                .stop_reason
                .as_ref()
                .is_some_and(|reason| format!("{reason:?}").to_lowercase().contains("cancel"));
            out.push(ExecutionStreamEvent::SubAgentEnded {
                id,
                name: title,
                success: !cancelled,
                tool_call_id: None,
                background: None,
            });
        }
        Some(v1::StateUpdate::Running(_)) => {
            if first_seen {
                out.push(ExecutionStreamEvent::SubAgentStarted {
                    id,
                    name: title,
                    tool_call_id: None,
                    depth: None,
                    preview: None,
                    background: None,
                });
            } else {
                out.push(ExecutionStreamEvent::SubAgentProgress {
                    id,
                    tool_call_id: None,
                    activity: Some(title),
                    output_tokens: None,
                    tool_uses: None,
                });
            }
        }
        _ => {
            if first_seen {
                out.push(ExecutionStreamEvent::SubAgentStarted {
                    id,
                    name: title,
                    tool_call_id: None,
                    depth: None,
                    preview: None,
                    background: None,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema as v1;

    #[test]
    fn folds_text_tools_and_usage() {
        let mut fold = TurnFold::default();
        let mut events = Vec::new();
        apply_update(
            &mut fold,
            &v1::SessionUpdate::AgentMessageChunk(v1::ContentChunk::new(v1::ContentBlock::Text(
                v1::TextContent::new("Hel".to_string()),
            ))),
            &mut events,
        );
        apply_update(
            &mut fold,
            &v1::SessionUpdate::ToolCall(
                v1::ToolCall::new("c1", "Run tests")
                    .status(v1::ToolCallStatus::InProgress)
                    .content(vec![v1::ToolCallContent::Content(v1::Content::new(
                        v1::ContentBlock::Text(v1::TextContent::new("cargo test".to_string())),
                    ))]),
            ),
            &mut events,
        );
        apply_update(
            &mut fold,
            &v1::SessionUpdate::ToolCallUpdate(v1::ToolCallUpdate::new(
                "c1",
                v1::ToolCallUpdateFields::new().status(v1::ToolCallStatus::Completed),
            )),
            &mut events,
        );
        assert_eq!(fold.text, "Hel");
        assert_eq!(fold.tools["c1"].status, "completed");
        assert_eq!(fold.tools["c1"].result_text, "cargo test");
        assert!(matches!(events[0], ExecutionStreamEvent::LlmDelta { .. }));
        assert!(matches!(events[1], ExecutionStreamEvent::ToolStart { .. }));
        assert!(matches!(events[2], ExecutionStreamEvent::ToolEnd { .. }));
    }

    #[test]
    fn finalizes_unfinished_tool_calls() {
        let mut fold = TurnFold::default();
        let mut events = Vec::new();
        apply_update(
            &mut fold,
            &v1::SessionUpdate::ToolCall(
                v1::ToolCall::new("c1", "Run tests").status(v1::ToolCallStatus::InProgress),
            ),
            &mut events,
        );
        let mut final_events = Vec::new();
        fold.finalize_pending(&mut final_events, true);
        assert_eq!(fold.tools["c1"].status, "cancelled");
        assert_eq!(final_events.len(), 1);
        match &final_events[0] {
            ExecutionStreamEvent::ToolEnd {
                success,
                error_code,
                ..
            } => {
                assert!(!success);
                assert_eq!(error_code.as_deref(), Some("external_tool_cancelled"));
            }
            other => panic!("unexpected event: {other:?}"),
        }
        let mut second = Vec::new();
        fold.finalize_pending(&mut second, true);
        assert!(second.is_empty());
    }

    #[test]
    fn caps_raw_update_trace() {
        let mut fold = TurnFold::default();
        let mut events = Vec::new();
        for index in 0..(MAX_RAW_UPDATES + 2) {
            apply_update(
                &mut fold,
                &v1::SessionUpdate::AgentMessageChunk(v1::ContentChunk::new(
                    v1::ContentBlock::Text(v1::TextContent::new(format!("{index}"))),
                )),
                &mut events,
            );
        }
        assert_eq!(fold.raw_updates.len(), MAX_RAW_UPDATES);
        assert!(fold.raw_updates_truncated);
    }
}
