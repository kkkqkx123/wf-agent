use wf_client::WfClient;
use wf_types::message::{Message, MessageContent, MessageContentValue, MessageRole};

use crate::error::{CliError, CliResult};
use crate::tool_output::{collapse_output, collapse_shell_tail, infer_kind, ToolOutputConfig};
use crate::transcript::{EntryKind, HistoryLine, Role};
use wf_types::tool::DisplayKind;

/// One replayed tool block, produced alongside its scrollback rows.
/// The interactive controller registers these after row sequence
/// assignment so replayed tool rows gain the same copy glyph, toggle
/// and `/copy tool` coverage as live blocks. `line_index` is the
/// summary row's position in the generated lines and `body_len` the
/// count of body rows after it; `output` keeps the full stored text
/// the preview rows were collapsed from.
#[derive(Debug, Clone)]
pub struct ReplayToolBlock {
    pub tool_call_id: String,
    pub tool_name: String,
    pub success: bool,
    pub output: String,
    /// Spill coordinates when the replay source carries them (iteration
    /// history) and the overflow was retained; message-path blocks stay
    /// excerpt-only with `None`.
    pub spill_ref: Option<(u32, usize)>,
    pub line_index: usize,
    pub body_len: usize,
}

/// Rebuild scrollback lines for a session id (execution or agent loop id).
///
/// The function tries live then persisted sources: conversation messages plus
/// iteration tool details. The produced lines use the same roles as the live
/// session so replay is visually identical.
/// Rebuild scrollback lines with merged Markdown rules applied to
/// committed assistant text (surface `assistant`). Display-only; stored
/// payloads never change, empty patterns are skipped, and a bad rule
/// keeps already-produced output instead of breaking the session.
pub fn records_to_lines_with_rules(
    records: &[Message],
    rules: &[wf_types::cli::CliMarkdownRule],
) -> Vec<HistoryLine> {
    let mut lines = records_to_lines(records);
    if rules.is_empty() {
        return lines;
    }
    for line in &mut lines {
        if !line.is_markdown() {
            continue;
        }
        let text = line.source_text();
        if text.trim().is_empty() {
            continue;
        }
        let transformed =
            tui_core::tool_output::apply_snapshot_markdown_rules(&text, rules, "assistant");
        if transformed != text {
            let state = line.state;
            let role = line.role;
            let seq = line.seq_no();
            *line = HistoryLine::markdown_with(transformed, state, role).with_seq_no(seq);
        }
    }
    lines
}

/// Full replay loader with Markdown rules applied to committed assistant
/// text. `replay_scrollack` stays as the empty-rules wrapper so existing
/// callers keep builtin-only behavior.
pub async fn replay_scrollack_with_rules(
    client: &WfClient,
    session_id: &str,
    rules: &[wf_types::cli::CliMarkdownRule],
) -> CliResult<Vec<HistoryLine>> {
    let mut lines = replay_scrollack(client, session_id).await?;
    if !rules.is_empty() {
        for line in &mut lines {
            if !line.is_markdown() {
                continue;
            }
            let text = line.source_text();
            let transformed =
                tui_core::tool_output::apply_snapshot_markdown_rules(&text, rules, "assistant");
            if transformed != text {
                let state = line.state;
                let role = line.role;
                let seq = line.seq_no();
                *line = HistoryLine::markdown_with(transformed, state, role).with_seq_no(seq);
            }
        }
    }
    Ok(lines)
}

/// Paged replay loader with Markdown rules applied to committed assistant
/// text. Streaming views stay untransformed, matching the live path.
pub async fn replay_scrollack_page_with_rules(
    client: &WfClient,
    session_id: &str,
    before_timestamp: Option<i64>,
    limit: u64,
    rules: &[wf_types::cli::CliMarkdownRule],
) -> CliResult<ReplayPage> {
    let mut page = replay_scrollack_page(client, session_id, before_timestamp, limit).await?;
    if !rules.is_empty() {
        for line in &mut page.lines {
            if !line.is_markdown() {
                continue;
            }
            let text = line.source_text();
            let transformed =
                tui_core::tool_output::apply_snapshot_markdown_rules(&text, rules, "assistant");
            if transformed != text {
                let state = line.state;
                let role = line.role;
                let seq = line.seq_no();
                *line = HistoryLine::markdown_with(transformed, state, role).with_seq_no(seq);
            }
        }
    }
    Ok(page)
}

pub async fn replay_scrollack(client: &WfClient, session_id: &str) -> CliResult<Vec<HistoryLine>> {
    Ok(replay_scrollack_blocks(client, session_id).await?.0)
}

/// Full replay loader also returning the tool block descriptors
/// parallel to the generated lines.
async fn replay_scrollack_blocks(
    client: &WfClient,
    session_id: &str,
) -> CliResult<(Vec<HistoryLine>, Vec<ReplayToolBlock>)> {
    // Validate the session exists (live or persisted).
    let summary = loop_summary(client, session_id).await?;
    if summary.is_none() {
        return Err(CliError::Business(format!(
            "execution not found: {session_id}"
        )));
    }

    // Collect messages. Prefer agent-loop scoped messages, fall back to
    // execution scoped messages.
    let mut records = loop_messages(client, session_id).await;
    if records.is_empty() {
        records = execution_messages(client, session_id).await;
    }
    // Already sorted by timestamp server-side, but ensure order.
    records.sort_by_key(|r| r.timestamp);

    // Shared record -> row conversion (also used by the paged loader).
    let (mut lines, mut blocks) = records_to_lines_and_blocks(&records);

    // Enrich with iteration tool details when messages did not cover them.
    // This also covers cases where no messages were persisted (pure iteration
    // history path).
    if lines.is_empty() {
        let history = iteration_details(client, session_id).await;
        for detail in history {
            push_iteration_detail(&mut lines, &mut blocks, &detail);
        }
    } else {
        // Even when messages exist, append any missing tool iterations that
        // were not represented as Tool messages (some executors store tool
        // calls only in iteration records).
        let history = iteration_details(client, session_id).await;
        // Check if we already have tool lines; if not, add them.
        let has_tool_line = lines.iter().any(|l| {
            let txt = message_line_text(l);
            txt.starts_with("▲ ") || txt.starts_with("✓ ") || txt.starts_with("✗ ")
        });
        if !has_tool_line && !history.is_empty() {
            for detail in &history {
                push_iteration_tool_calls(&mut lines, &mut blocks, detail);
            }
        }
    }

    if lines.is_empty() {
        // Fallback: at least show the session header so replay is not empty.
        lines.push(HistoryLine::new_role(
            format!("session {session_id}"),
            Role::Muted,
        ));
    }

    // Append a closing summary line similar to live sessions when we have
    // a summary with timing.
    if let Some(summary) = loop_summary(client, session_id).await? {
        lines.push(summary_history_line(
            summary
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or(session_id),
            summary
                .get("current_iteration")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32,
            summary.get("start_time").and_then(|v| v.as_i64()),
            summary.get("end_time").and_then(|v| v.as_i64()),
        ));
    }

    Ok((lines, blocks))
}

/// Default number of records fetched per replay page when a session is too
/// long to materialize in one pass.
pub const REPLAY_PAGE_LIMIT: u64 = 200;

/// One page of replay history: the converted lines plus the cursor needed to
/// fetch the page that precedes it (older messages).
pub struct ReplayPage {
    pub lines: Vec<HistoryLine>,
    /// Tool block descriptors parallel to `lines` (summary row indices
    /// are positions inside this page's lines).
    pub tool_blocks: Vec<ReplayToolBlock>,
    /// Timestamp cursor of the earliest record on this page; pass it as
    /// `before_timestamp` to load the older page. `None` means this page
    /// already reached the beginning of the session.
    pub next_before: Option<i64>,
    /// Whether older records still exist beyond this page.
    pub has_more: bool,
}

/// Load one page of persisted scrollback for a session id, newest first.
///
/// `before_timestamp = None` returns the most recent `limit` records (the
/// tail the user sees first). Each older page is fetched by passing the
/// previous page's [`ReplayPage::next_before`] as the cursor. The full
/// loader [`replay_scrollack`] remains as the fallback for history that
/// cannot be paged, and for tests.
pub async fn replay_scrollack_page(
    client: &WfClient,
    session_id: &str,
    before_timestamp: Option<i64>,
    limit: u64,
) -> CliResult<ReplayPage> {
    // Validate the session exists (live or persisted), like the full loader.
    let summary = loop_summary(client, session_id).await?;
    if summary.is_none() {
        return Err(CliError::Business(format!(
            "execution not found: {session_id}"
        )));
    }

    // The conversation endpoint pages by offset, not by timestamp: pull the
    // full ledger once and slice the requested window locally so the pager
    // keeps its timestamp-cursor contract.
    let mut records = loop_messages(client, session_id).await;
    if records.is_empty() {
        records = execution_messages(client, session_id).await;
    }
    records.sort_by_key(|r| r.timestamp);
    let older_count = match before_timestamp {
        None => records.len(),
        Some(before) => records.iter().filter(|r| r.timestamp < before).count(),
    };
    let mut window: Vec<Message> = match before_timestamp {
        None => records.into_iter().rev().take(limit as usize).collect(),
        Some(before) => records
            .into_iter()
            .filter(|r| r.timestamp < before)
            .rev()
            .take(limit as usize)
            .collect(),
    };
    // Newest-first take above; restore oldest -> newest for rendering.
    window.reverse();
    let has_more = older_count > window.len();
    let next_before = window.first().map(|r| r.timestamp).filter(|_| has_more);
    let (mut lines, tool_blocks) = records_to_lines_and_blocks(&window);

    // The newest page is the bottom of the conversation: close it with the
    // same summary line a live session (and the full loader) appends. Older
    // pages are pure history and must not repeat it.
    if before_timestamp.is_none() && lines.is_empty() && !has_more {
        // No persisted messages at all (pure iteration-history path): fall
        // back to the full loader once so the tail page stays identical to a
        // full replay. Iteration history has no timestamps to page over.
        let (lines, tool_blocks) = replay_scrollack_blocks(client, session_id).await?;
        return Ok(ReplayPage {
            lines,
            tool_blocks,
            next_before: None,
            has_more: false,
        });
    }
    if before_timestamp.is_none() {
        if let Some(s) = summary.as_ref() {
            lines.push(summary_history_line(
                s.get("id").and_then(|v| v.as_str()).unwrap_or(session_id),
                s.get("current_iteration")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32,
                s.get("start_time").and_then(|v| v.as_i64()),
                s.get("end_time").and_then(|v| v.as_i64()),
            ));
        }
    }

    Ok(ReplayPage {
        lines,
        tool_blocks,
        next_before,
        has_more,
    })
}

/// Find the most recent session id (by start time descending). Considers
/// completed, failed, running and any status, live and persisted. Scoped
/// to the handle's workspace directory.
pub async fn latest_session_id(client: &WfClient) -> CliResult<Option<String>> {
    if let Ok(value) = client
        .get_json::<serde_json::Value>(
            &client.with_directory_query("/api/v1/agent-loops/latest-session-anchor"),
        )
        .await
    {
        let id = value
            .get("data")
            .and_then(|v| v.as_str())
            .or_else(|| value.as_str())
            .map(str::to_string);
        if id.is_some() {
            return Ok(id);
        }
    }

    let data: serde_json::Value = client
        .get_json(&client.with_directory_query("/api/v1/agent-loops/summaries"))
        .await?;
    let mut summaries = data
        .get("items")
        .and_then(|v| v.as_array())
        .cloned()
        .or_else(|| data.as_array().cloned())
        .unwrap_or_default();
    if summaries.is_empty() {
        return Ok(None);
    }
    // Prefer Completed/Failed/Running but fallback to any if none match.
    summaries.sort_by_key(|s| {
        std::cmp::Reverse(s.get("start_time").and_then(|v| v.as_i64()).unwrap_or(0))
    });
    // First try to find a Completed or Failed, then any.
    if let Some(found) = summaries.iter().find(|s| {
        matches!(
            s.get("status").and_then(|v| v.as_str()).unwrap_or(""),
            "completed" | "failed" | "Completed" | "Failed"
        )
    }) {
        return Ok(found.get("id").and_then(|v| v.as_str()).map(str::to_string));
    }
    Ok(summaries
        .first()
        .and_then(|s| s.get("id"))
        .and_then(|v| v.as_str())
        .map(str::to_string))
}

/// Conversation records backing the session tree browser: agent-loop
/// messages first, execution messages as fallback, oldest first. Unlike
/// the replay loaders this skips the summary validation so the tree can
/// also open over sessions whose summary is temporarily unavailable.
pub(crate) async fn conversation_records(client: &WfClient, session_id: &str) -> Vec<Message> {
    let mut records = loop_messages(client, session_id).await;
    if records.is_empty() {
        records = execution_messages(client, session_id).await;
    }
    records.sort_by_key(|r| r.timestamp);
    records
}

async fn loop_summary(client: &WfClient, session_id: &str) -> CliResult<Option<serde_json::Value>> {
    match client
        .get_json::<serde_json::Value>(&format!("/api/v1/agent-loops/{session_id}/summary"))
        .await
    {
        Ok(summary) if !summary.is_null() => Ok(Some(summary)),
        _ => Ok(None),
    }
}

async fn loop_messages(client: &WfClient, session_id: &str) -> Vec<Message> {
    let data: Result<serde_json::Value, _> = client
        .get_json(&format!(
            "/api/v1/agent-loops/{session_id}/conversation?limit=5000"
        ))
        .await;
    conversation_items(data)
}

async fn execution_messages(client: &WfClient, session_id: &str) -> Vec<Message> {
    let data: Result<serde_json::Value, _> = client
        .get_json(&format!(
            "/api/v1/messages/by-execution/{session_id}?limit=5000&offset=0"
        ))
        .await;
    conversation_items(data)
}

fn conversation_items(data: Result<serde_json::Value, wf_client::ClientError>) -> Vec<Message> {
    let items = data
        .ok()
        .and_then(|v| {
            v.get("items")
                .and_then(|items| serde_json::from_value(items.clone()).ok())
                .or_else(|| serde_json::from_value(v).ok())
        })
        .unwrap_or_default();
    items
}

pub(crate) async fn iteration_details(
    client: &WfClient,
    session_id: &str,
) -> Vec<serde_json::Value> {
    let data: Result<serde_json::Value, _> = client
        .get_json(&format!(
            "/api/v1/agent-loops/{session_id}/iteration-history"
        ))
        .await;
    data.ok()
        .and_then(|v| {
            v.get("items")
                .and_then(|items| items.as_array().cloned())
                .or_else(|| v.as_array().cloned())
        })
        .unwrap_or_default()
}

fn push_iteration_detail(
    lines: &mut Vec<HistoryLine>,
    blocks: &mut Vec<ReplayToolBlock>,
    detail: &serde_json::Value,
) {
    if let Some(content) = detail.get("response_content").and_then(|v| v.as_str()) {
        if !content.trim().is_empty() {
            lines.push(HistoryLine::markdown(content.to_string()));
        }
    }
    push_iteration_tool_calls(lines, blocks, detail);
}

/// Whether one iteration-history call carries a fetchable retained
/// overflow: a local spill path at the call level, or a remote pointer
/// inside the result payload. Mirrors the spill endpoint criteria.
fn iteration_call_spill_retained(call: &serde_json::Value) -> bool {
    if call
        .get("output_path")
        .and_then(|v| v.as_str())
        .is_some_and(|path| !path.is_empty())
    {
        return true;
    }
    let Some(object) = call.get("result").and_then(|v| v.as_object()) else {
        return false;
    };
    object.get("remote").and_then(|v| v.as_bool()) == Some(true)
        && object.get("truncated").and_then(|v| v.as_bool()) == Some(true)
        && ["output_path", "outputPath"].iter().any(|key| {
            object
                .get(*key)
                .and_then(|v| v.as_str())
                .is_some_and(|path| !path.is_empty())
        })
}

/// Stored result text of one iteration-history call: string payloads
/// verbatim, other payloads as compact JSON, absent as empty.
fn iteration_call_result_text(call: &serde_json::Value) -> String {
    match call.get("result") {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(serde_json::Value::Null) | None => String::new(),
        Some(value) => serde_json::to_string(value).unwrap_or_default(),
    }
}

fn push_iteration_tool_calls(
    lines: &mut Vec<HistoryLine>,
    blocks: &mut Vec<ReplayToolBlock>,
    detail: &serde_json::Value,
) {
    let calls = detail
        .get("tool_calls")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let iteration = detail
        .get("iteration")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;
    let (preview_lines, preview_chars) = replay_preview_budgets();
    for (index, call) in calls.iter().enumerate() {
        let name = call.get("name").and_then(|v| v.as_str()).unwrap_or("tool");
        lines.push(
            HistoryLine::new_role(format!("▲ {name}"), Role::Muted)
                .with_kind(EntryKind::ToolSummary),
        );
        let success = call
            .get("success")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let tool_call_id = call
            .get("tool_call_id")
            .and_then(|v| v.as_str())
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("iter-{iteration}-{index}"));
        // The call's position in the audit trail is its spill index;
        // the coordinate is only meaningful when an overflow retained.
        let spill_ref = iteration_call_spill_retained(call).then_some((iteration, index));
        let text = iteration_call_result_text(call);
        push_replay_tool_block(
            lines,
            blocks,
            ReplayToolBlockData {
                tool_call_id,
                name,
                success,
                text: &text,
                spill_ref,
            },
            preview_lines,
            preview_chars,
        );
    }
}

fn message_text(message: &Message) -> String {
    match &message.content {
        MessageContentValue::Text(text) => text.clone(),
        MessageContentValue::Rich(parts) => parts
            .iter()
            .filter_map(|part| match part {
                MessageContent::Text { text } => Some(text.clone()),
                MessageContent::Thinking { thinking, .. } => Some(thinking.clone()),
                MessageContent::ToolResult { tool_result } => Some(tool_result.content.clone()),
                MessageContent::ImageUrl { image_url } => {
                    Some(wf_types::message::image_block_label(image_url))
                }
                MessageContent::ToolUse { .. } => None,
                MessageContent::InputAudio { .. } => Some("[audio]".to_string()),
                MessageContent::OutputAudio { audio } => Some(
                    audio
                        .transcript
                        .clone()
                        .unwrap_or_else(|| "[output audio]".to_string()),
                ),
                MessageContent::FileInput { file } => Some(
                    file.filename
                        .as_deref()
                        .map(|name| format!("[file: {name}]"))
                        .unwrap_or_else(|| "[file]".to_string()),
                ),
                MessageContent::RedactedThinking { .. } => Some("[redacted thinking]".to_string()),
                MessageContent::Native { provider, kind, .. } => {
                    let label = [provider.as_str(), kind.as_str()]
                        .into_iter()
                        .filter(|segment| !segment.is_empty())
                        .collect::<Vec<_>>()
                        .join("/");
                    Some(if label.is_empty() {
                        "[native block]".to_string()
                    } else {
                        format!("[native block: {label}]")
                    })
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

/// One text-bearing rich part as a history entry in the message role's
/// own presentation: user parts carry the prompt mark, assistant parts
/// render as markdown.
fn role_text_entry(role: &MessageRole, text: String) -> HistoryLine {
    match role {
        MessageRole::User => {
            HistoryLine::new_role(format!("> {text}"), Role::Accent).with_kind(EntryKind::User)
        }
        _ => HistoryLine::markdown(text),
    }
}

/// Rich user/assistant messages become one entry per content part, in
/// part order: thinking parts become reasoning entries instead of being
/// glued into the surrounding text, tool-use parts are handled by the
/// declared/rich tool rows the caller appends afterwards.
fn rich_role_lines(
    message: &Message,
    lines: &mut Vec<HistoryLine>,
    blocks: &mut Vec<ReplayToolBlock>,
    preview_lines: usize,
    preview_chars: usize,
) {
    let MessageContentValue::Rich(parts) = &message.content else {
        return;
    };
    for part in parts {
        match part {
            MessageContent::Text { text } => {
                if !text.trim().is_empty() {
                    lines.push(role_text_entry(&message.role, text.clone()));
                }
            }
            MessageContent::Thinking { thinking, .. } => {
                if !thinking.trim().is_empty() {
                    lines.push(
                        HistoryLine::new_role(format!("💭 {thinking}"), Role::Muted)
                            .with_kind(EntryKind::Reasoning),
                    );
                }
            }
            MessageContent::RedactedThinking { .. } => {
                lines.push(
                    HistoryLine::new_role("💭 [redacted thinking]", Role::Muted)
                        .with_kind(EntryKind::Reasoning),
                );
            }
            MessageContent::ToolResult { tool_result } => {
                if !tool_result.content.trim().is_empty() {
                    // Tool results build a block like text tool messages,
                    // never a host-role prose entry.
                    let success = tool_result
                        .is_error
                        .map(|is_error| !is_error)
                        .unwrap_or(true);
                    let name = message
                        .tool_name
                        .clone()
                        .unwrap_or_else(|| "tool".to_string());
                    push_replay_tool_block(
                        lines,
                        blocks,
                        ReplayToolBlockData {
                            tool_call_id: tool_result.tool_use_id.clone(),
                            name: &name,
                            success,
                            text: &tool_result.content,
                            spill_ref: None,
                        },
                        preview_lines,
                        preview_chars,
                    );
                }
            }
            MessageContent::ImageUrl { image_url } => {
                lines.push(role_text_entry(
                    &message.role,
                    wf_types::message::image_block_label(image_url),
                ));
            }
            MessageContent::InputAudio { .. } => {
                lines.push(role_text_entry(&message.role, "[audio]".to_string()));
            }
            MessageContent::OutputAudio { audio } => {
                lines.push(role_text_entry(
                    &message.role,
                    audio
                        .transcript
                        .clone()
                        .unwrap_or_else(|| "[output audio]".to_string()),
                ));
            }
            MessageContent::FileInput { file } => {
                let label = file
                    .filename
                    .as_deref()
                    .map(|name| format!("[file: {name}]"))
                    .unwrap_or_else(|| "[file]".to_string());
                lines.push(role_text_entry(&message.role, label));
            }
            MessageContent::Native { provider, kind, .. } => {
                let label = [provider.as_str(), kind.as_str()]
                    .into_iter()
                    .filter(|segment| !segment.is_empty())
                    .collect::<Vec<_>>()
                    .join("/");
                let label = if label.is_empty() {
                    "[native block]".to_string()
                } else {
                    format!("[native block: {label}]")
                };
                lines.push(role_text_entry(&message.role, label));
            }
            MessageContent::ToolUse { .. } => {}
        }
    }
}

/// Tool names carried only as content parts (no `tool_calls` field).
/// Without this, assistant messages that embed bare `ToolUse` parts lose
/// their tool rows in replay while the live path shows them.
fn rich_tool_use_names(message: &Message) -> Vec<String> {
    match &message.content {
        MessageContentValue::Rich(parts) => parts
            .iter()
            .filter_map(|part| match part {
                MessageContent::ToolUse { tool_use } => Some(tool_use.name.clone()),
                _ => None,
            })
            .collect(),
        MessageContentValue::Text(_) => Vec::new(),
    }
}

/// Success signal for a persisted tool message: content-level error flag
/// first, then explicit metadata, with the keyword scan only as a fallback
/// for messages written before any marker.
fn tool_success_from_message(message: &Message, text: &str) -> bool {
    if let MessageContentValue::Rich(parts) = &message.content {
        for part in parts {
            if let MessageContent::ToolResult { tool_result } = part {
                if let Some(is_error) = tool_result.is_error {
                    return !is_error;
                }
            }
        }
    }
    if let Some(metadata) = message.metadata.as_ref() {
        if let Some(success) = metadata.get("success").and_then(|value| value.as_bool()) {
            return success;
        }
        if let Some(status) = metadata.get("status").and_then(|value| value.as_str()) {
            match status.to_ascii_lowercase().as_str() {
                "success" | "ok" | "completed" => return true,
                "error" | "failed" | "failure" => return false,
                _ => {}
            }
        }
    }
    let lower = text.to_lowercase();
    !(lower.contains("error") || lower.contains("failed"))
}

/// Preview budgets shared with the live transcript so replayed rows read
/// exactly like live rows. These track the live defaults from
/// [`ToolOutputConfig`]; replay has no user config to read.
fn replay_preview_budgets() -> (usize, usize) {
    let config = ToolOutputConfig::default();
    (config.preview_max_lines, config.preview_max_chars)
}

/// Block payload handed to [`push_replay_tool_block`].
struct ReplayToolBlockData<'a> {
    tool_call_id: String,
    name: &'a str,
    success: bool,
    text: &'a str,
    spill_ref: Option<(u32, usize)>,
}

/// Emit one replayed tool block's rows (summary plus collapsed preview,
/// retrieval bodies hidden) and register its descriptor. Empty results
/// keep the bare summary row only, matching the live empty-block shape;
/// retrieval outputs are copyable from the stored text even though no
/// body rows show.
fn push_replay_tool_block(
    lines: &mut Vec<HistoryLine>,
    blocks: &mut Vec<ReplayToolBlock>,
    data: ReplayToolBlockData<'_>,
    preview_lines: usize,
    preview_chars: usize,
) {
    let ReplayToolBlockData {
        tool_call_id,
        name,
        success,
        text,
        spill_ref,
    } = data;
    let prefix = if success { "✓" } else { "✗" };
    let role = if success { Role::Add } else { Role::Error };
    let line_index = lines.len();
    if text.trim().is_empty() {
        lines.push(
            HistoryLine::new_role(format!("{prefix} {name}"), role)
                .with_kind(EntryKind::ToolSummary),
        );
        return;
    }
    if success && infer_kind(name) == DisplayKind::Count {
        // Retrieval bodies stay hidden like the live transcript: the
        // count summary is the whole inline story.
        let total = text.lines().count();
        let summary = if total == 1 {
            format!("{prefix} {name} · 1 line")
        } else {
            format!("{prefix} {name} · {total} lines")
        };
        lines.push(HistoryLine::new_role(summary, role).with_kind(EntryKind::ToolSummary));
        blocks.push(ReplayToolBlock {
            tool_call_id,
            tool_name: name.to_string(),
            success,
            output: text.to_string(),
            spill_ref,
            line_index,
            body_len: 0,
        });
        return;
    }
    let preview = if infer_kind(name) == DisplayKind::ShellTail {
        collapse_shell_tail(text, preview_lines, preview_chars)
    } else {
        collapse_output(text, preview_lines, preview_chars)
    };
    let summary = if preview.overflow {
        if preview.hidden_lines > 0 {
            format!("{prefix} {name} · +{} lines", preview.hidden_lines)
        } else {
            format!("{prefix} {name} · +more")
        }
    } else {
        format!("{prefix} {name}")
    };
    lines.push(HistoryLine::new_role(summary, role).with_kind(EntryKind::ToolSummary));
    let mut body_len = 0usize;
    for row in preview.text.lines() {
        lines.push(
            HistoryLine::new_role(row.to_string(), Role::Muted).with_kind(EntryKind::ToolBody),
        );
        body_len += 1;
    }
    blocks.push(ReplayToolBlock {
        tool_call_id,
        tool_name: name.to_string(),
        success,
        output: text.to_string(),
        spill_ref,
        line_index,
        body_len,
    });
}

/// Summary rows for tool calls declared on the message envelope. Returns
/// the emitted names so bare content parts can skip duplicates.
fn push_declared_tool_calls(lines: &mut Vec<HistoryLine>, message: &Message) -> Vec<String> {
    let mut names = Vec::new();
    if let Some(calls) = &message.tool_calls {
        for call in calls {
            lines.push(
                HistoryLine::new_role(format!("▲ {}", call.function.name), Role::Muted)
                    .with_kind(EntryKind::ToolSummary),
            );
            names.push(call.function.name.clone());
        }
    }
    names
}

/// Summary rows for bare `ToolUse` content parts without an envelope entry.
fn push_rich_tool_uses(lines: &mut Vec<HistoryLine>, message: &Message, skip: &[String]) {
    for name in rich_tool_use_names(message) {
        if skip.iter().any(|known| known == &name) {
            continue;
        }
        lines.push(
            HistoryLine::new_role(format!("▲ {name}"), Role::Muted)
                .with_kind(EntryKind::ToolSummary),
        );
    }
}

/// Convert messages (ascending by timestamp) into the same lines the
/// live session renders. Shared by the full loader ([`replay_scrollack`]) and
/// the paged loader ([`replay_scrollack_page`]) so a paged replay stays
/// visually identical to a full one.
fn records_to_lines(records: &[Message]) -> Vec<HistoryLine> {
    records_to_lines_and_blocks(records).0
}

fn records_to_lines_and_blocks(records: &[Message]) -> (Vec<HistoryLine>, Vec<ReplayToolBlock>) {
    let mut lines: Vec<HistoryLine> = Vec::new();
    let mut blocks: Vec<ReplayToolBlock> = Vec::new();
    let (preview_lines, preview_chars) = replay_preview_budgets();
    for message in records {
        if matches!(message.role, MessageRole::User | MessageRole::Assistant)
            && matches!(message.content, MessageContentValue::Rich(_))
        {
            rich_role_lines(
                message,
                &mut lines,
                &mut blocks,
                preview_lines,
                preview_chars,
            );
            let declared = push_declared_tool_calls(&mut lines, message);
            push_rich_tool_uses(&mut lines, message, &declared);
            continue;
        }
        let text = message_text(message);
        if text.trim().is_empty() {
            // Still handle tool calls carried on the message.
            let declared = push_declared_tool_calls(&mut lines, message);
            push_rich_tool_uses(&mut lines, message, &declared);
            continue;
        }
        match &message.role {
            MessageRole::User => {
                lines.push(
                    HistoryLine::new_role(format!("> {text}"), Role::Accent)
                        .with_kind(EntryKind::User),
                );
                let declared = push_declared_tool_calls(&mut lines, message);
                push_rich_tool_uses(&mut lines, message, &declared);
            }
            MessageRole::Assistant => {
                lines.push(HistoryLine::markdown(text.clone()));
                let declared = push_declared_tool_calls(&mut lines, message);
                push_rich_tool_uses(&mut lines, message, &declared);
            }
            MessageRole::Tool => {
                let name = message
                    .tool_name
                    .clone()
                    .unwrap_or_else(|| "tool".to_string());
                let success = tool_success_from_message(message, &text);
                let tool_call_id = message
                    .tool_call_id
                    .clone()
                    .filter(|id| !id.is_empty())
                    .unwrap_or_else(|| format!("replay-msg-{}", message.id));
                push_replay_tool_block(
                    &mut lines,
                    &mut blocks,
                    ReplayToolBlockData {
                        tool_call_id,
                        name: &name,
                        success,
                        text: &text,
                        spill_ref: None,
                    },
                    preview_lines,
                    preview_chars,
                );
            }
            MessageRole::System => {
                lines.push(HistoryLine::new_role(text, Role::Muted));
            }
        }
    }
    (lines, blocks)
}

/// Closing summary line (▣ id · iterations · duration), shared by the full
/// and paged loaders so the newest page ends exactly like a live session.
fn summary_history_line(
    id: &str,
    iterations: u32,
    start: Option<i64>,
    end: Option<i64>,
) -> HistoryLine {
    let duration_ms = match (start, end) {
        (Some(start), Some(end)) => (end - start).max(0) as u64,
        _ => 0,
    };
    let summary_line = if duration_ms > 0 {
        format!(
            "▣ {id} · {iterations} iterations · {}",
            format_duration_short(duration_ms)
        )
    } else {
        format!("▣ {id} · {iterations} iterations")
    };
    HistoryLine::new_role(summary_line, Role::Muted)
}

fn message_line_text(line: &HistoryLine) -> String {
    // Extract plain text from HistoryLine's display at large width (single
    // line). We approximate by using raw_lines with large width.
    line.raw_lines(1000).join(" ")
}

fn format_duration_short(ms: u64) -> String {
    if ms >= 60_000 {
        format!("{}m{:02}s", ms / 60_000, (ms % 60_000) / 1_000)
    } else if ms >= 1_000 {
        format!("{:.1}s", ms as f64 / 1_000.0)
    } else {
        format!("{ms}ms")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::message::{MessageContentValue, MessageRole};

    fn make_message(id: &str, role: MessageRole, text: &str, ts: i64) -> Message {
        Message {
            id: id.into(),
            role,
            content: MessageContentValue::Text(text.to_string()),
            timestamp: ts,
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }
    }

    #[test]
    fn records_convert_to_lines() {
        let records = vec![
            make_message("m1", MessageRole::User, "hello", 1001),
            make_message("m2", MessageRole::Assistant, "hi there", 1002),
        ];
        let lines = records_to_lines(&records);
        let texts: Vec<String> = lines.iter().flat_map(|l| l.raw_lines(80)).collect();
        assert!(texts.iter().any(|t| t.contains("hello")));
        assert!(texts.iter().any(|t| t.contains("hi there")));
    }

    #[test]
    fn tool_messages_collapse_with_hidden_line_hint() {
        let body = (0..50)
            .map(|i| format!("output line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let message = Message {
            id: "t1".into(),
            role: MessageRole::Tool,
            content: MessageContentValue::Text(body),
            timestamp: 1003,
            tool_call_id: Some("call-1".to_string()),
            tool_name: Some("execute_command".to_string()),
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        };
        let lines = records_to_lines(std::slice::from_ref(&message));
        let texts: Vec<String> = lines.iter().flat_map(|l| l.raw_lines(80)).collect();
        assert!(texts.iter().any(|t| t.contains("+40 lines")), "{texts:?}");
        assert!(
            texts.iter().any(|t| t.contains("output line 49")),
            "{texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t.contains("output line 0\n")),
            "{texts:?}"
        );
    }

    #[test]
    fn retrieval_tool_messages_hide_their_body() {
        let body = (0..50)
            .map(|i| format!("file line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let message = Message {
            id: "t2".into(),
            role: MessageRole::Tool,
            content: MessageContentValue::Text(body),
            timestamp: 1004,
            tool_call_id: Some("call-2".to_string()),
            tool_name: Some("read_file".to_string()),
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        };
        let lines = records_to_lines(std::slice::from_ref(&message));
        let texts: Vec<String> = lines.iter().flat_map(|l| l.raw_lines(80)).collect();
        assert_eq!(texts.len(), 1, "{texts:?}");
        assert!(texts[0].contains("50 lines"), "{texts:?}");
    }

    #[test]
    fn bare_tool_use_parts_keep_their_summary_row() {
        use wf_types::message::{MessageContent, ToolUseContent};
        let message = Message {
            id: "a1".into(),
            role: MessageRole::Assistant,
            content: MessageContentValue::Rich(vec![MessageContent::ToolUse {
                tool_use: ToolUseContent {
                    id: "call-3".to_string(),
                    name: "grep_search".to_string(),
                    input: serde_json::json!({}),
                    thought_signature: None,
                },
            }]),
            timestamp: 1005,
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        };
        let lines = records_to_lines(std::slice::from_ref(&message));
        let texts: Vec<String> = lines.iter().flat_map(|l| l.raw_lines(80)).collect();
        assert!(
            texts.iter().any(|t| t.contains("▲ grep_search")),
            "{texts:?}"
        );
    }

    #[test]
    fn explicit_metadata_success_beats_keyword_scan() {
        let mut metadata = std::collections::HashMap::new();
        metadata.insert("success".to_string(), serde_json::json!(true));
        let message = Message {
            id: "t3".into(),
            role: MessageRole::Tool,
            content: MessageContentValue::Text("no error found in scan".to_string()),
            timestamp: 1006,
            tool_call_id: Some("call-4".to_string()),
            tool_name: Some("grep_search".to_string()),
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: Some(metadata),
        };
        let lines = records_to_lines(std::slice::from_ref(&message));
        let texts: Vec<String> = lines.iter().flat_map(|l| l.raw_lines(80)).collect();
        assert!(texts.iter().any(|t| t.starts_with("✓")), "{texts:?}");
    }

    #[test]
    fn rich_thinking_parts_become_reasoning_entries() {
        use crate::transcript::EntryKind;
        let message = Message {
            id: "m9".into(),
            role: MessageRole::Assistant,
            content: MessageContentValue::Rich(vec![
                MessageContent::Thinking {
                    thinking: "deep thought".to_string(),
                    signature: None,
                },
                MessageContent::Text {
                    text: "final answer".to_string(),
                },
            ]),
            timestamp: 1009,
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        };
        let lines = records_to_lines(std::slice::from_ref(&message));
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[0].kind(), EntryKind::Reasoning);
        assert!(lines[0].source_text().starts_with("💭 deep thought"));
        assert_eq!(lines[1].kind(), EntryKind::Assistant);
        assert_eq!(lines[1].source_text(), "final answer");
    }

    #[test]
    fn replay_tool_messages_emit_block_descriptors() {
        let message = Message {
            id: "t1".into(),
            role: MessageRole::Tool,
            content: MessageContentValue::Text("alpha\nbeta".to_string()),
            timestamp: 1003,
            tool_call_id: Some("call-1".to_string()),
            tool_name: Some("execute_command".to_string()),
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        };
        let (lines, blocks) = records_to_lines_and_blocks(std::slice::from_ref(&message));
        assert_eq!(blocks.len(), 1, "{lines:?}");
        let block = &blocks[0];
        assert_eq!(block.tool_call_id, "call-1");
        assert_eq!(block.output, "alpha\nbeta");
        assert_eq!(block.spill_ref, None);
        assert_eq!(lines[block.line_index].kind(), EntryKind::ToolSummary);
        assert_eq!(block.body_len, 2);
        assert_eq!(lines.len(), block.line_index + 1 + block.body_len);
    }

    #[test]
    fn replay_rich_tool_result_parts_build_blocks() {
        use wf_types::message::{MessageContent, ToolResultContent};
        let message = Message {
            id: "u1".into(),
            role: MessageRole::User,
            content: MessageContentValue::Rich(vec![MessageContent::ToolResult {
                tool_result: ToolResultContent {
                    tool_use_id: "call-9".to_string(),
                    content: "part output".to_string(),
                    blocks: None,
                    is_error: Some(false),
                },
            }]),
            timestamp: 1010,
            tool_call_id: None,
            tool_name: Some("grep_search".to_string()),
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        };
        let (lines, blocks) = records_to_lines_and_blocks(std::slice::from_ref(&message));
        assert_eq!(blocks.len(), 1, "{lines:?}");
        assert_eq!(blocks[0].tool_call_id, "call-9");
        assert_eq!(blocks[0].output, "part output");
        assert_eq!(lines[blocks[0].line_index].kind(), EntryKind::ToolSummary);
    }

    #[test]
    fn replay_iteration_calls_carry_spill_coordinates_when_retained() {
        let detail = serde_json::json!({
            "iteration": 4,
            "tool_calls": [
                {"name": "execute_command", "success": true, "result": "plain"},
                {"name": "execute_command", "success": true, "result": "spilled text", "output_path": "/tmp/wf-tool-output/tool_1.txt"},
            ],
        });
        let mut lines = Vec::new();
        let mut blocks = Vec::new();
        push_iteration_tool_calls(&mut lines, &mut blocks, &detail);
        assert_eq!(blocks.len(), 2, "{lines:?}");
        assert_eq!(blocks[0].spill_ref, None);
        assert_eq!(blocks[1].spill_ref, Some((4, 1)));
        assert_eq!(blocks[1].output, "spilled text");
        // Each block summary is preceded by its start row and followed by
        // its preview body row.
        assert_eq!(lines[blocks[1].line_index].kind(), EntryKind::ToolSummary);
        assert_eq!(blocks[1].body_len, 1);
    }

    #[test]
    fn conversation_items_parse_page_shell() {
        let data = serde_json::json!({
            "items": [
                {"id": "m1", "role": "user", "content": "hi", "timestamp": 5},
            ],
            "limit": 10,
            "offset": 0,
            "total": 1,
        });
        let items = conversation_items(Ok(data));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id.as_str(), "m1");
    }
}
