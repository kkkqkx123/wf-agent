//! Conversation write-back self-consumption (compression chain closure).
//!
//! The agent engine owns its conversation session, so message arrays are
//! written back by the engine itself instead of a cross-layer registry: a
//! small consumer task subscribes to the event bus (already wired for the
//! loop) and applies:
//!
//! - `CONTEXT_COMPRESSION_COMPLETED` events (compression results) and
//! - `CONVERSATION_WRITEBACK_COMPLETED` events (triggered nested-agent
//!   results)
//!
//! matching this agent loop's id to the live session.
//!
//! Versioned write-back (shared semantics): the completed event carries the
//! array version the result was produced from (the version of the matching
//! trigger point). The consumer applies the write-back only when the session
//! is still at that version — concurrent appends during the child/summary
//! run win over the stale result.

use std::sync::Arc;

use tokio::sync::RwLock;
use tracing::debug;
use wf_core::EventBus;
use wf_execution_shared::context_store::{check_anchor, WritebackOp};
use wf_execution_shared::conversation_session::{ConversationSession, CONVERSATION_CONTEXT_ID};
use wf_execution_shared::{
    ContextCompressionCompletedMeta, ContextCompressionFailedMeta,
    ConversationWritebackCompletedMeta,
};
use wf_types::checkpoint::CheckpointTiming;
use wf_types::events::EventType;
use wf_types::message::Message;

use crate::checkpoint::AgentCheckpointIntegration;
use crate::entity::AgentLoopEntity;

/// Post-compression checkpoint context for the consumer task: the live
/// entity snapshotted after a summary write-back lands, through the same
/// strategy gate as every other boundary checkpoint. `None` disables the
/// post-compression checkpoint while keeping write-back application.
pub struct CompressionCheckpoint {
    pub entity: Arc<AgentLoopEntity>,
    pub integration: AgentCheckpointIntegration,
}

/// Spawn a task applying versioned write-backs (compression results and
/// nested-agent conversation write-backs) to the live conversation of one
/// agent loop. The task runs until aborted (the caller drops/aborts the
/// returned handle when the loop finishes) or the bus closes.
pub fn spawn_conversation_compression_consumer(
    bus: Arc<EventBus>,
    agent_loop_id: String,
    conversation: Arc<RwLock<ConversationSession>>,
    entity: Option<Arc<AgentLoopEntity>>,
    checkpoint: Option<CompressionCheckpoint>,
    limits: wf_types::config::limits::CompactionLimits,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut subscription = bus.subscribe();
        while let Ok(event) = subscription.recv().await {
            if event.execution_id.as_deref() != Some(agent_loop_id.as_str()) {
                continue;
            }
            match event.r#type {
                EventType::ContextCompressionCompleted => {
                    let meta = match ContextCompressionCompletedMeta::try_from(&event) {
                        Ok(meta) => meta,
                        Err(_) => continue,
                    };
                    if meta.target_context_id != CONVERSATION_CONTEXT_ID {
                        continue;
                    }
                    let anchor = meta.array_version;
                    let still_over = meta.still_over_budget;
                    let run_id = meta.run_id.clone();
                    let has_blocks = !meta.blocks.is_empty();
                    let Some(fold_ratios) = apply_compression(&conversation, meta, &limits).await
                    else {
                        // Stale results still release the backpressure
                        // anchor so later iterations do not wait on a run
                        // whose output was discarded. The discard is published
                        // as a versioned record so the trace shows why the
                        // paired completion never took effect. The run
                        // identity travels along so redundant runs stay
                        // linkable to their claim.
                        let current = conversation.read().await.conversation_version();
                        conversation.write().await.end_compression_flight(anchor);
                        let reason = format!(
                            "array version mismatch (expected {anchor}, current {current})"
                        );
                        let discarded =
                            wf_execution_shared::context_store::build_stale_discarded_event(
                                &agent_loop_id,
                                Some(agent_loop_id.as_str()),
                                CONVERSATION_CONTEXT_ID,
                                anchor,
                                current,
                                &reason,
                                run_id.as_deref(),
                            );
                        let _ = bus.publish(discarded);
                        continue;
                    };
                    if !fold_ratios.is_empty() {
                        if let Some(engine) = entity
                            .as_ref()
                            .and_then(|entity| entity.compaction_engine_handle())
                        {
                            for ratio in fold_ratios {
                                engine.observe_fold(ratio);
                            }
                        }
                    }
                    if still_over {
                        let mut session = conversation.write().await;
                        let new_version = session.conversation_version();
                        session.mark_compression_emitted(new_version);
                        // Still-high results either request handoff directly
                        // (plan-mode in `Normal` mode) or count toward the
                        // parking streak (forced and handoff-mode results).
                        // The streak threshold lives in the tracker so the
                        // emitter and the waiter escalate on the same count.
                        session.note_still_over_budget(has_blocks);
                        let streak = session.still_over_budget_streak();
                        if session.should_escalate_still_over_budget() {
                            tracing::error!(
                                agent_loop_id = %agent_loop_id,
                                version = new_version,
                                streak = streak,
                                "compressed conversation still exceeds budget; requires new messages before retrigger"
                            );
                        }
                    } else {
                        conversation.write().await.reset_still_over_budget();
                    }
                    // Snapshot the compressed view; best-effort so a
                    // checkpoint failure never breaks the consumer loop.
                    if let Some(ref ctx) = checkpoint {
                        if let Err(e) = ctx
                            .integration
                            .create_checkpoint_gated(
                                &ctx.entity,
                                CheckpointTiming::AfterCompression,
                                None,
                            )
                            .await
                        {
                            debug!(
                                "Post-compression checkpoint failed for {}: {}",
                                agent_loop_id, e
                            );
                        }
                    }
                }
                EventType::ContextCompressionFailed => {
                    let meta = match ContextCompressionFailedMeta::try_from(&event) {
                        Ok(meta) => meta,
                        Err(_) => continue,
                    };
                    if meta.target_context_id != CONVERSATION_CONTEXT_ID {
                        continue;
                    }
                    // Terminal failure releases the backpressure anchor; the
                    // emission guard stays, so the version re-arms only when
                    // new messages advance it. A pending plan dies with its
                    // run so a late completion can never apply it.
                    let mut session = conversation.write().await;
                    session.clear_pending_compaction();
                    session.end_compression_flight(meta.array_version);
                }
                EventType::ContextCompressionDiscarded => {
                    let meta = match wf_execution_shared::ContextCompressionDiscardedMeta::try_from(
                        &event,
                    ) {
                        Ok(meta) => meta,
                        Err(_) => continue,
                    };
                    if meta.target_context_id != CONVERSATION_CONTEXT_ID {
                        continue;
                    }
                    let mut session = conversation.write().await;
                    session.clear_pending_compaction();
                    session.end_compression_flight(meta.array_version);
                }
                EventType::ConversationWritebackCompleted => {
                    let meta = match ConversationWritebackCompletedMeta::try_from(&event) {
                        Ok(meta) => meta,
                        Err(_) => continue,
                    };
                    if meta.target_context_id != CONVERSATION_CONTEXT_ID {
                        continue;
                    }
                    let Some(op) = WritebackOp::from_operation_name(&meta.operation) else {
                        debug!(
                            "Conversation write-back ignored: unknown operation '{}'",
                            meta.operation
                        );
                        continue;
                    };
                    apply_versioned_writeback(&conversation, meta.array_version, op, meta.messages)
                        .await;
                }
                _ => {}
            }
        }
    })
}

/// Apply one compressed conversation snapshot: append the summarized
/// messages to the session history and switch the read projection to the
/// summary view, but only when the session is still at the version the
/// compression was produced from; newer messages win otherwise.
///
/// Compression never replaces the conversation: the full history is kept
/// and only the view narrows, so undoing compression is a zero-cost view
/// switch back to the full history. A successful write-back also releases
/// the backpressure anchor for that version.
///
/// Returns `Some(fold_ratios)` when the summary was applied (possibly empty),
/// or `None` when the session moved on and the stale result was discarded.
/// `fold_ratios` carries one retention sample per re-compressed block.
pub async fn apply_compression(
    conversation: &Arc<RwLock<ConversationSession>>,
    meta: ContextCompressionCompletedMeta,
    limits: &wf_types::config::limits::CompactionLimits,
) -> Option<Vec<f64>> {
    let mut session = conversation.write().await;
    if !check_anchor(session.conversation_version(), meta.array_version) {
        debug!(
            "Stale conversation write-back at version {} (current {}), discarding",
            meta.array_version,
            session.conversation_version()
        );
        return None;
    }
    // Plan-mode completions carry block outcomes: transition the planned
    // blocks and cut the segmented view. Legacy completions keep the
    // single-summary path.
    let fold_ratios = if !meta.blocks.is_empty() {
        session.apply_compaction_result(meta.messages, &meta.blocks, limits)
    } else {
        session.clear_pending_compaction();
        session.compress_with_tail(meta.messages, meta.tail_keep);
        Vec::new()
    };
    session.end_compression_flight(meta.array_version);
    Some(fold_ratios)
}

/// Apply a host-validated destructive replacement to the live conversation.
///
/// The shrink proof must already have been recomputed by the host through
/// `validate_replacement`; this function performs the ordered write-back:
/// archive reference registration (inside `replace_range_with_view`), view
/// persist and version bump, then returns the new conversation version and
/// the pruned fold segment ids so the caller can notify. Raw history is
/// retained, so the operation is reversible via `restore_full_view`.
///
/// Returns `None` when the anchor is stale and unsafe to rebase, or when
/// the engine's range does not match real session sequences — in both cases
/// newer messages win.
pub async fn apply_replacement(
    conversation: &Arc<RwLock<ConversationSession>>,
    anchor_version: u64,
    replacement: &wf_execution_shared::Replacement,
) -> Option<(u64, Vec<String>)> {
    let mut session = conversation.write().await;
    let anchored = check_anchor(session.conversation_version(), anchor_version);
    if !anchored && !session.is_rebase_safe_for_range(replacement.start_seq, replacement.end_seq) {
        debug!(
            "Stale replacement write-back at version {} (current {}), discarding",
            anchor_version,
            session.conversation_version()
        );
        return None;
    }
    if !anchored {
        debug!(
            "Replacement rebased at version {} (current {}), tail preserved",
            anchor_version,
            session.conversation_version()
        );
    }
    let pruned = session.replace_range_with_view(
        replacement.start_seq,
        replacement.end_seq,
        replacement.summary.clone(),
        &replacement.archive_ref,
    );
    let pruned = match pruned {
        Some(pruned) => pruned,
        None => {
            debug!(
                "Replacement range {}-{} not present in session, discarding",
                replacement.start_seq, replacement.end_seq
            );
            return None;
        }
    };
    if !pruned.is_empty() {
        debug!(
            "Replacement pruned {} fold segments: {:?}",
            pruned.len(),
            pruned
        );
    }
    session.end_compression_flight(anchor_version);
    Some((session.conversation_version(), pruned))
}

/// Apply a versioned conversation write-back (append only): mutate the
/// session only when it is still at `anchor_version`; newer messages win
/// otherwise (stale results are discarded, mirroring the compression path).
///
/// Public so every versioned write-back path (the compression self-consumer,
/// nested-agent write-back consumers) shares the same semantics.
pub async fn apply_versioned_writeback(
    conversation: &Arc<RwLock<ConversationSession>>,
    anchor_version: u64,
    operation: WritebackOp,
    messages: Vec<Message>,
) {
    let mut session = conversation.write().await;
    if !check_anchor(session.conversation_version(), anchor_version) {
        debug!(
            "Stale conversation write-back at version {} (current {}), discarding",
            anchor_version,
            session.conversation_version()
        );
        return;
    }
    match operation {
        WritebackOp::Append => {
            for message in messages {
                session.add_message(message);
            }
        }
        WritebackOp::Replace => {
            // Event-driven replace carries the replacement summary as the
            // single message and an empty archive reference. The full range
            // path goes through `apply_replacement`, which receives the
            // engine's archive reference directly.
            if let Some(summary) = messages.into_iter().next() {
                let (start, end) = session.seq_range().unwrap_or((0, 0));
                let _ = session.replace_range_with_view(start, end, summary, "");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::events::BaseEvent;
    use wf_types::message::{Message, MessageContentValue, MessageRole};

    fn text_message(role: MessageRole, text: &str) -> Message {
        Message {
            id: wf_common::generate_id(),
            role,
            content: MessageContentValue::Text(text.to_string()),
            timestamp: wf_common::now(),
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }
    }

    fn replacement(start: u64, end: u64) -> wf_execution_shared::Replacement {
        wf_execution_shared::Replacement {
            start_seq: start,
            end_seq: end,
            summary: text_message(MessageRole::Assistant, "summary"),
            archive_ref: "archive://replace".to_string(),
            proof_hint: wf_execution_shared::ShrinkProof {
                old_tokens: 100,
                new_tokens: 10,
            },
        }
    }

    #[tokio::test]
    async fn applies_replacement_at_matching_version() {
        let conversation = Arc::new(RwLock::new(ConversationSession::with_token_limit(100)));
        {
            let mut session = conversation.write().await;
            session.add_message(text_message(MessageRole::User, "a"));
            session.add_message(text_message(MessageRole::User, "b"));
        }
        let version = conversation.read().await.conversation_version();
        let applied = apply_replacement(&conversation, version, &replacement(0, 1)).await;
        assert!(applied.is_some());
        let session = conversation.read().await;
        assert_eq!(session.view_messages().len(), 1);
        assert_eq!(session.view_messages()[0].role, MessageRole::Assistant);
    }

    #[tokio::test]
    async fn discards_replacement_at_stale_version() {
        let conversation = Arc::new(RwLock::new(ConversationSession::with_token_limit(100)));
        {
            let mut session = conversation.write().await;
            session.add_message(text_message(MessageRole::User, "a"));
        }
        let stale = conversation.read().await.conversation_version();
        conversation
            .write()
            .await
            .add_message(text_message(MessageRole::User, "newer"));
        let rebased = apply_replacement(&conversation, stale, &replacement(0, 0)).await;
        assert!(
            rebased.is_some(),
            "tail-only append rebases instead of discarding"
        );
        let session = conversation.read().await;
        assert_eq!(session.view_messages().len(), 2);
    }

    fn completed_event(agent_loop_id: &str, version: u64, messages: &[Message]) -> BaseEvent {
        wf_execution_shared::build_context_compression_completed_event(
            agent_loop_id,
            Some(agent_loop_id),
            &wf_execution_shared::ContextCompressionCompleted {
                target_context_id: CONVERSATION_CONTEXT_ID,
                array_version: version,
                tokens_after: 5,
                messages: Some(messages),
                tail_keep: 0,
                degraded: false,
                still_over_budget: false,
                blocks: &[],
            },
        )
    }

    fn writeback_event(
        agent_loop_id: &str,
        version: u64,
        operation: &str,
        messages: &[Message],
    ) -> BaseEvent {
        wf_execution_shared::build_conversation_writeback_completed_event(
            agent_loop_id,
            Some(agent_loop_id),
            CONVERSATION_CONTEXT_ID,
            version,
            operation,
            messages,
        )
    }

    #[tokio::test]
    async fn applies_matching_compression_result() {
        let bus = Arc::new(EventBus::new(8));
        let conversation = Arc::new(RwLock::new(ConversationSession::with_token_limit(100)));
        conversation
            .write()
            .await
            .add_message(text_message(MessageRole::User, "hello"));
        let version = conversation.read().await.conversation_version();

        let handle = spawn_conversation_compression_consumer(
            bus.clone(),
            "loop-1".to_string(),
            conversation.clone(),
            None,
            None,
            wf_execution_shared::compaction::builtin_compaction_limits(),
        );
        let sub = bus.subscribe();
        // Wait for the consumer subscription to be live.
        while bus.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
        bus.publish(completed_event(
            "loop-1",
            version,
            &[text_message(MessageRole::Assistant, "compressed")],
        ))
        .unwrap();
        drop(sub);

        // The append bumps the version; wait until it does.
        assert!(
            wf_common::poll_until(
                std::time::Duration::from_millis(10),
                std::time::Duration::from_secs(2),
                || async { conversation.read().await.conversation_version() > version },
            )
            .await,
            "conversation version did not advance within 2s"
        );
        let session = conversation.read().await;
        // Compression appends the summary to the history and narrows the
        // view: history keeps everything, the LLM projection shrinks.
        assert_eq!(session.history().len(), 2);
        assert_eq!(session.history()[0].role, MessageRole::User);
        assert_eq!(session.history()[1].role, MessageRole::Assistant);
        assert_eq!(session.view_messages().len(), 1);
        assert_eq!(session.view_messages()[0].role, MessageRole::Assistant);
        handle.abort();
    }

    #[tokio::test]
    async fn discards_compression_for_stale_version() {
        let bus = Arc::new(EventBus::new(8));
        let conversation = Arc::new(RwLock::new(ConversationSession::with_token_limit(100)));
        conversation
            .write()
            .await
            .add_message(text_message(MessageRole::User, "hello"));
        let stale_version = conversation.read().await.conversation_version();

        let handle = spawn_conversation_compression_consumer(
            bus.clone(),
            "loop-1".to_string(),
            conversation.clone(),
            None,
            None,
            wf_execution_shared::compaction::builtin_compaction_limits(),
        );
        let sub = bus.subscribe();
        while bus.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
        // The conversation moved on while the summary workflow ran.
        conversation
            .write()
            .await
            .add_message(text_message(MessageRole::User, "newer"));
        bus.publish(completed_event(
            "loop-1",
            stale_version,
            &[text_message(MessageRole::Assistant, "compressed")],
        ))
        .unwrap();
        drop(sub);

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let session = conversation.read().await;
        assert_eq!(session.messages().len(), 2, "newer messages must win");
        handle.abort();
    }

    #[tokio::test]
    async fn ignores_completions_of_other_loops() {
        let bus = Arc::new(EventBus::new(8));
        let conversation = Arc::new(RwLock::new(ConversationSession::with_token_limit(100)));
        conversation
            .write()
            .await
            .add_message(text_message(MessageRole::User, "hello"));
        let version = conversation.read().await.conversation_version();

        let handle = spawn_conversation_compression_consumer(
            bus.clone(),
            "loop-1".to_string(),
            conversation.clone(),
            None,
            None,
            wf_execution_shared::compaction::builtin_compaction_limits(),
        );
        let sub = bus.subscribe();
        while bus.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
        bus.publish(completed_event(
            "other-loop",
            version,
            &[text_message(MessageRole::Assistant, "compressed")],
        ))
        .unwrap();
        drop(sub);

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let session = conversation.read().await;
        assert_eq!(session.messages().len(), 1);
        assert_eq!(session.messages()[0].role, MessageRole::User);
        handle.abort();
    }

    #[tokio::test]
    async fn appends_nested_agent_writeback_at_matching_version() {
        let bus = Arc::new(EventBus::new(8));
        let conversation = Arc::new(RwLock::new(ConversationSession::with_token_limit(100)));
        conversation
            .write()
            .await
            .add_message(text_message(MessageRole::User, "hello"));
        let version = conversation.read().await.conversation_version();

        let handle = spawn_conversation_compression_consumer(
            bus.clone(),
            "loop-1".to_string(),
            conversation.clone(),
            None,
            None,
            wf_execution_shared::compaction::builtin_compaction_limits(),
        );
        let sub = bus.subscribe();
        while bus.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
        // Append-mode write-back (nested agent result).
        bus.publish(writeback_event(
            "loop-1",
            version,
            wf_execution_shared::WRITEBACK_OPERATION_APPEND,
            &[text_message(MessageRole::Assistant, "child result")],
        ))
        .unwrap();
        drop(sub);

        assert!(
            wf_common::poll_until(
                std::time::Duration::from_millis(10),
                std::time::Duration::from_secs(2),
                || async { conversation.read().await.messages().len() == 2 },
            )
            .await,
            "nested-agent write-back did not land within 2s"
        );
        let session = conversation.read().await;
        assert_eq!(session.messages().len(), 2);
        assert_eq!(session.messages()[1].role, MessageRole::Assistant);
        assert_eq!(
            session.messages()[1].content,
            MessageContentValue::Text("child result".to_string())
        );
        handle.abort();
    }

    #[tokio::test]
    async fn discards_stale_nested_agent_writeback() {
        let bus = Arc::new(EventBus::new(8));
        let conversation = Arc::new(RwLock::new(ConversationSession::with_token_limit(100)));
        conversation
            .write()
            .await
            .add_message(text_message(MessageRole::User, "hello"));
        let stale_version = conversation.read().await.conversation_version();

        let handle = spawn_conversation_compression_consumer(
            bus.clone(),
            "loop-1".to_string(),
            conversation.clone(),
            None,
            None,
            wf_execution_shared::compaction::builtin_compaction_limits(),
        );
        let sub = bus.subscribe();
        while bus.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
        // The parent loop moved on while the child ran: the append must be
        // discarded (newer messages win).
        conversation
            .write()
            .await
            .add_message(text_message(MessageRole::User, "newer"));
        bus.publish(writeback_event(
            "loop-1",
            stale_version,
            wf_execution_shared::WRITEBACK_OPERATION_APPEND,
            &[text_message(MessageRole::Assistant, "stale child result")],
        ))
        .unwrap();
        drop(sub);

        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let session = conversation.read().await;
        assert_eq!(session.messages().len(), 2, "newer messages must win");
        assert_eq!(
            session.messages()[1].content,
            MessageContentValue::Text("newer".to_string())
        );
        handle.abort();
    }

    #[tokio::test]
    async fn completion_releases_flight_and_keeps_tail() {
        let bus = Arc::new(EventBus::new(8));
        let conversation = Arc::new(RwLock::new(ConversationSession::with_token_limit(100)));
        {
            let mut session = conversation.write().await;
            session.add_message(text_message(MessageRole::User, "first"));
            session.add_message(text_message(MessageRole::User, "second"));
        }
        let version = conversation.read().await.conversation_version();
        conversation
            .write()
            .await
            .begin_compression_flight(version, false);
        assert!(conversation.read().await.compression_flight().is_some());

        let handle = spawn_conversation_compression_consumer(
            bus.clone(),
            "loop-1".to_string(),
            conversation.clone(),
            None,
            None,
            wf_execution_shared::compaction::builtin_compaction_limits(),
        );
        let sub = bus.subscribe();
        while bus.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
        let event = wf_execution_shared::build_context_compression_completed_event(
            "loop-1",
            Some("loop-1"),
            &wf_execution_shared::ContextCompressionCompleted {
                target_context_id: CONVERSATION_CONTEXT_ID,
                array_version: version,
                tokens_after: 5,
                messages: Some(&[text_message(MessageRole::Assistant, "compressed")]),
                tail_keep: 1,
                degraded: false,
                still_over_budget: false,
                blocks: &[],
            },
        );
        bus.publish(event).unwrap();
        drop(sub);

        assert!(
            wf_common::poll_until(
                std::time::Duration::from_millis(10),
                std::time::Duration::from_secs(2),
                || async { conversation.read().await.compression_flight().is_none() },
            )
            .await,
            "compression flight did not release within 2s"
        );
        let session = conversation.read().await;
        assert!(session.compression_flight().is_none());
        // Summary plus one retained tail message.
        assert_eq!(session.view_messages().len(), 2);
        handle.abort();
    }

    #[tokio::test]
    async fn failure_event_releases_flight_without_writeback() {
        let bus = Arc::new(EventBus::new(8));
        let conversation = Arc::new(RwLock::new(ConversationSession::with_token_limit(100)));
        conversation
            .write()
            .await
            .add_message(text_message(MessageRole::User, "hello"));
        let version = conversation.read().await.conversation_version();
        conversation
            .write()
            .await
            .begin_compression_flight(version, false);

        let handle = spawn_conversation_compression_consumer(
            bus.clone(),
            "loop-1".to_string(),
            conversation.clone(),
            None,
            None,
            wf_execution_shared::compaction::builtin_compaction_limits(),
        );
        let sub = bus.subscribe();
        while bus.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
        bus.publish(wf_execution_shared::build_context_compression_failed_event(
            "loop-1",
            Some("loop-1"),
            CONVERSATION_CONTEXT_ID,
            version,
            3,
            "timed out",
        ))
        .unwrap();
        drop(sub);

        assert!(
            wf_common::poll_until(
                std::time::Duration::from_millis(10),
                std::time::Duration::from_secs(2),
                || async { conversation.read().await.compression_flight().is_none() },
            )
            .await,
            "failure did not release the compression flight within 2s"
        );
        let session = conversation.read().await;
        assert!(session.compression_flight().is_none());
        assert_eq!(session.messages().len(), 1, "no write-back on failure");
        handle.abort();
    }
}
