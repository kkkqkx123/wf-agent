use wf_types::message::{
    AppendMessageOperation, FilterMessageOperation, InsertMessageOperation, Message,
    MessageContent, MessageContentValue, MessageOperationConfig, MessageOperationStats,
    MessageRole, ReplaceMessageOperation, RollbackMessageOperation,
};

/// Apply one message-array operation as a pure function: the input slice is
/// never mutated, a new array plus stats is returned.
///
/// Supported operations are the user-facing context operations (append, insert,
/// replace, filter) executed by the workflow context processor and trigger
/// actions against a named message context. Snapshot operations (`Rollback`,
/// `BatchManagement`) are owned by checkpoints, not by message arrays: they are
/// no-ops here and return the input unchanged.
///
/// Isolation rule: the agent conversation session never calls this helper.
/// It only appends through `ConversationSession::add_message` and switches
/// the `MessageView` for compression. `Insert` and `Replace` are reserved
/// for workflow draft contexts; applying them to an agent history would
/// break sequence stability and branch lineage.
pub fn apply(
    messages: &[Message],
    operation: &MessageOperationConfig,
) -> (Vec<Message>, MessageOperationStats) {
    match operation {
        MessageOperationConfig::Append(op) => apply_append(messages, op),
        MessageOperationConfig::Insert(op) => apply_insert(messages, op),
        MessageOperationConfig::Replace(op) => apply_replace(messages, op),
        MessageOperationConfig::Filter(op) => apply_filter(messages, op),
        MessageOperationConfig::Rollback(op) => apply_rollback(messages, op),
        MessageOperationConfig::BatchManagement(_) => {
            (messages.to_vec(), unchanged_stats(messages.len()))
        }
    }
}

/// Extract messages of one role (`exclude` inverts the selection). Shared by
/// the `Filter` operation and by compression sub-workflows preparing an
/// explicit summary input.
pub fn extract_by_role(messages: &[Message], role: MessageRole, exclude: bool) -> Vec<Message> {
    messages
        .iter()
        .filter(|m| (m.role == role) != exclude)
        .cloned()
        .collect()
}

/// All text pieces of one message (text content plus rich text parts).
fn message_text(message: &Message) -> String {
    match &message.content {
        MessageContentValue::Text(text) => text.clone(),
        MessageContentValue::Rich(parts) => parts
            .iter()
            .filter_map(|part| match part {
                MessageContent::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn unchanged_stats(total_after: usize) -> MessageOperationStats {
    MessageOperationStats {
        added: 0,
        removed: 0,
        modified: 0,
        total_after: total_after as u32,
    }
}

fn apply_append(
    messages: &[Message],
    op: &AppendMessageOperation,
) -> (Vec<Message>, MessageOperationStats) {
    let mut out = messages.to_vec();
    out.extend(op.messages.iter().cloned());
    let added = op.messages.len() as u32;
    (
        out,
        MessageOperationStats {
            added,
            removed: 0,
            modified: 0,
            total_after: messages.len() as u32 + added,
        },
    )
}

fn apply_insert(
    messages: &[Message],
    op: &InsertMessageOperation,
) -> (Vec<Message>, MessageOperationStats) {
    let mut out = messages.to_vec();
    let index = (op.index as usize).min(out.len());
    for (offset, message) in op.messages.iter().enumerate() {
        out.insert(index + offset, message.clone());
    }
    let added = op.messages.len() as u32;
    (
        out,
        MessageOperationStats {
            added,
            removed: 0,
            modified: 0,
            total_after: messages.len() as u32 + added,
        },
    )
}

fn apply_replace(
    messages: &[Message],
    op: &ReplaceMessageOperation,
) -> (Vec<Message>, MessageOperationStats) {
    let mut out = messages.to_vec();
    let modified = if (op.index as usize) < out.len() {
        out[op.index as usize] = op.message.clone();
        1
    } else {
        0
    };
    (
        out,
        MessageOperationStats {
            added: 0,
            removed: 0,
            modified,
            total_after: messages.len() as u32,
        },
    )
}

fn apply_filter(
    messages: &[Message],
    op: &FilterMessageOperation,
) -> (Vec<Message>, MessageOperationStats) {
    let mut out: Vec<Message> = messages.to_vec();
    if let Some(role) = &op.role {
        let exclude = op.exclude.unwrap_or(false);
        out.retain(|m| (m.role != *role) == exclude);
    }
    if let Some(custom) = &op.custom_filter {
        out.retain(|m| message_text(m).contains(custom));
    }
    let removed = messages.len() as u32 - out.len() as u32;
    let total_after = out.len() as u32;
    (
        out,
        MessageOperationStats {
            added: 0,
            removed,
            modified: 0,
            total_after,
        },
    )
}

fn apply_rollback(
    messages: &[Message],
    _op: &RollbackMessageOperation,
) -> (Vec<Message>, MessageOperationStats) {
    (messages.to_vec(), unchanged_stats(messages.len()))
}

/// Start index of the retained tail inside an array of `total` entries.
/// Single source for recent-tail arithmetic shared by workflow write-back
/// and agent view construction so both sides keep the same tail.
pub fn select_tail_start(total: usize, keep: usize) -> usize {
    total.saturating_sub(keep)
}

/// Merge a compressed summary batch with the retained tail of the active
/// array. Shared by workflow write-back and agent view construction so both
/// sides keep the same tail semantics: summary first, then the last
/// `tail_keep` active messages, deduplicated by message id.
pub fn merge_compressed_with_tail(
    mut summary: Vec<Message>,
    active: &[Message],
    tail_keep: usize,
) -> Vec<Message> {
    if tail_keep == 0 || active.is_empty() {
        return summary;
    }
    let known: std::collections::HashSet<String> = summary.iter().map(|m| m.id.clone()).collect();
    let start = select_tail_start(active.len(), tail_keep);
    for message in active.iter().skip(start) {
        if !known.contains(&message.id) {
            summary.push(message.clone());
        }
    }
    summary
}

/// Number of trailing messages fitting into a token budget.
/// Shared by chat bounded reads and tree path reads so both sides keep
/// the same suffix rule: zero budget or fitting input keeps everything,
/// otherwise the largest fitting suffix, always keeping at least one
/// message so the current turn can still run.
pub fn fitting_tail_len(
    messages: &[Message],
    limit: u64,
    estimator: &wf_llm::TokenEstimator,
) -> usize {
    if messages.is_empty() || limit == 0 {
        return messages.len();
    }
    if wf_llm::count::estimate_messages_with(messages, estimator) as u64 <= limit {
        return messages.len();
    }
    let mut used = 0u64;
    let mut kept = 0usize;
    for message in messages.iter().rev() {
        used = used
            .saturating_add(wf_llm::count::estimate_message_tokens_with(message, estimator) as u64);
        if used > limit {
            break;
        }
        kept += 1;
    }
    kept.max(1).min(messages.len())
}

/// Narrow a materialized array to its largest fitting suffix for a
/// per-request budget. History stays intact at the caller; only the
/// returned request narrows. Thin wrapper over `fitting_tail_len` so
/// chat and tree share one suffix rule instead of two reverse loops.
pub fn truncate_to_budget(
    messages: Vec<Message>,
    limit: u64,
    estimator: &wf_llm::TokenEstimator,
) -> (Vec<Message>, usize) {
    if limit == 0 || messages.is_empty() {
        return (messages, 0);
    }
    let kept = fitting_tail_len(&messages, limit, estimator);
    let dropped = messages.len().saturating_sub(kept);
    if dropped == 0 {
        return (messages, 0);
    }
    (messages[messages.len() - kept..].to_vec(), dropped)
}

/// Whether an operation is safe for agent histories. Only `Append` (and
/// read-only `Filter` projections built at request time) qualify; `Insert`
/// and `Replace` would rewrite coordinates and are rejected on the agent
/// path. Workflow draft contexts may still use them.
pub fn is_agent_safe(operation: &MessageOperationConfig) -> bool {
    matches!(
        operation,
        MessageOperationConfig::Append(_) | MessageOperationConfig::BatchManagement(_)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::message::MessageContentValue;

    fn msg(role: MessageRole, text: &str) -> Message {
        Message {
            id: wf_common::generate_id(),
            role,
            content: MessageContentValue::Text(text.to_string()),
            timestamp: wf_common::time::now(),
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }
    }

    fn config(op: MessageOperationConfig) -> MessageOperationConfig {
        op
    }

    #[test]
    fn append_adds_messages() {
        let base = vec![msg(MessageRole::User, "q")];
        let (out, stats) = apply(
            &base,
            &config(MessageOperationConfig::Append(AppendMessageOperation {
                messages: vec![msg(MessageRole::Assistant, "a")],
                batch_index: None,
            })),
        );
        assert_eq!(out.len(), 2);
        assert_eq!(stats.added, 1);
        assert_eq!(base.len(), 1, "input slice is never mutated");
    }

    #[test]
    fn insert_clamps_out_of_range_index() {
        let base = vec![msg(MessageRole::User, "q")];
        let (out, _) = apply(
            &base,
            &config(MessageOperationConfig::Insert(InsertMessageOperation {
                messages: vec![msg(MessageRole::Assistant, "a")],
                index: 99,
            })),
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].role, MessageRole::Assistant);
    }

    #[test]
    fn replace_out_of_range_is_noop() {
        let base = vec![msg(MessageRole::User, "q")];
        let (out, stats) = apply(
            &base,
            &config(MessageOperationConfig::Replace(Box::new(
                ReplaceMessageOperation {
                    index: 5,
                    message: msg(MessageRole::User, "new"),
                },
            ))),
        );
        assert_eq!(out.len(), 1);
        assert_eq!(stats.modified, 0);
    }

    #[test]
    fn filter_by_role_and_exclude() {
        let base = vec![
            msg(MessageRole::System, "sys"),
            msg(MessageRole::User, "q1"),
            msg(MessageRole::Assistant, "a1"),
        ];
        let (users, _) = apply(
            &base,
            &config(MessageOperationConfig::Filter(FilterMessageOperation {
                role: Some(MessageRole::User),
                exclude: None,
                custom_filter: None,
            })),
        );
        assert_eq!(users.len(), 1);
        let (no_users, _) = apply(
            &base,
            &config(MessageOperationConfig::Filter(FilterMessageOperation {
                role: Some(MessageRole::User),
                exclude: Some(true),
                custom_filter: None,
            })),
        );
        assert_eq!(no_users.len(), 2);
    }

    #[test]
    fn filter_by_custom_text() {
        let base = vec![
            msg(MessageRole::User, "deploy x"),
            msg(MessageRole::User, "other"),
        ];
        let (out, stats) = apply(
            &base,
            &config(MessageOperationConfig::Filter(FilterMessageOperation {
                role: None,
                exclude: None,
                custom_filter: Some("deploy".to_string()),
            })),
        );
        assert_eq!(out.len(), 1);
        assert_eq!(stats.removed, 1);
    }

    #[test]
    fn rollback_is_owned_by_checkpoints_and_noops() {
        let base = vec![msg(MessageRole::User, "q")];
        let (out, stats) = apply(
            &base,
            &config(MessageOperationConfig::Rollback(
                wf_types::message::RollbackMessageOperation { target_batch: 0 },
            )),
        );
        assert_eq!(out.len(), 1);
        assert_eq!(stats.total_after, 1);
    }

    #[test]
    fn extract_by_role_selects_and_inverts() {
        let base = vec![
            msg(MessageRole::User, "q"),
            msg(MessageRole::Assistant, "a"),
        ];
        assert_eq!(extract_by_role(&base, MessageRole::User, false).len(), 1);
        assert_eq!(extract_by_role(&base, MessageRole::User, true).len(), 1);
        assert_eq!(
            extract_by_role(&base, MessageRole::User, true)[0].role,
            MessageRole::Assistant
        );
    }

    #[test]
    fn tail_start_counts_from_the_end() {
        assert_eq!(select_tail_start(5, 2), 3);
        assert_eq!(select_tail_start(2, 8), 0);
        assert_eq!(select_tail_start(0, 2), 0);
    }

    #[test]
    fn merge_compressed_keeps_tail_deduped() {
        let summary = vec![msg(MessageRole::Assistant, "summary")];
        let active = vec![
            msg(MessageRole::User, "first"),
            msg(MessageRole::User, "second"),
        ];
        let merged = merge_compressed_with_tail(summary, &active, 1);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[1].role, MessageRole::User);

        let summary = vec![msg(MessageRole::Assistant, "summary")];
        let merged = merge_compressed_with_tail(summary, &active, 0);
        assert_eq!(merged.len(), 1);
    }

    #[test]
    fn fitting_tail_shares_suffix_rule() {
        let base = vec![
            msg(MessageRole::User, "first message here"),
            msg(MessageRole::User, "second message here"),
            msg(MessageRole::User, "third message here"),
        ];
        assert_eq!(
            fitting_tail_len(&[], 10, &wf_llm::TokenEstimator::default()),
            0
        );
        assert_eq!(
            fitting_tail_len(&base, 0, &wf_llm::TokenEstimator::default()),
            base.len()
        );
        let (kept, dropped) =
            truncate_to_budget(base.clone(), 1, &wf_llm::TokenEstimator::default());
        assert_eq!(kept.len(), 1);
        assert_eq!(dropped, 2);
        let (kept, dropped) =
            truncate_to_budget(base.clone(), 0, &wf_llm::TokenEstimator::default());
        assert_eq!(kept.len(), base.len());
        assert_eq!(dropped, 0);
    }
}
