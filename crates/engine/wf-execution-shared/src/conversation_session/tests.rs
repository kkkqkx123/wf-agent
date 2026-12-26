use super::*;
use crate::token_tracker::RequestUsage;
use wf_llm::message_builder::{system_text, tool_result_message, user_text};
use wf_types::llm::MessageStreamUsage;
use wf_types::llm::TokenUsageStats;
use wf_types::message::{BlockOutcome, BlockState, CompactionMode, IndexEntry};
use wf_types::message::{CompressionBlock, SeqRange};

fn user(text: &str) -> Message {
    user_text(text)
}

#[test]
fn add_message_tracks_ledger_incrementally() {
    let mut session = ConversationSession::new();
    assert_eq!(session.estimated_conversation_tokens(), 0);
    assert_eq!(session.conversation_version(), 0);

    session.add_message(user("hello"));
    let v1 = session.conversation_version();
    let t1 = session.estimated_conversation_tokens();
    assert_eq!(v1, 1);
    assert!(t1 > 0);
    assert_eq!(session.state.messages.len(), 1);

    session.add_message(user("world"));
    let t2 = session.estimated_conversation_tokens();
    assert_eq!(session.conversation_version(), 2);
    assert!(t2 > t1, "estimate must grow with appends");
    assert_eq!(
        session.state.ledger.message_count(CONVERSATION_CONTEXT_ID),
        2
    );
}

#[test]
fn restore_history_replaces_projection_without_cached_estimate() {
    let mut session = ConversationSession::new();
    session.add_message(user("alpha"));
    session.add_message(user("beta"));
    let version_before = session.conversation_version();

    let fresh = vec![user(
        "a much longer replacement message that costs more tokens",
    )];
    session.restore_history(fresh, MessageView::Full);
    // Version bumped so stale guards invalidate; the estimate is computed
    // on demand from the projection, never from a cached ledger value.
    assert!(session.conversation_version() > version_before);
    assert_eq!(session.history().len(), 1);
    assert!(session.estimated_conversation_tokens() > 0);
}

#[test]
fn compress_switches_view_while_history_stays_append_only() {
    let mut session = ConversationSession::new();
    session.add_message(user("alpha"));
    session.add_message(user("beta"));
    let version_before = session.conversation_version();

    session.compress(vec![user("summary")]);

    // History grew: nothing was deleted.
    assert_eq!(session.history().len(), 3);
    assert_eq!(session.messages().len(), 3);
    assert!(session.conversation_version() > version_before);
    // The LLM projection shrank to the summary.
    let view = session.view_messages();
    assert_eq!(view.len(), 1);
    assert_ne!(session.view_messages().len(), session.history().len());
    assert!(matches!(
        session.active_view(),
        MessageView::Compacted { .. }
    ));
}

#[test]
fn undo_compression_restores_full_visibility_at_zero_cost() {
    let mut session = ConversationSession::new();
    session.add_message(user("alpha"));
    session.compress(vec![user("summary")]);
    assert_eq!(session.view_messages().len(), 1);

    session.restore_full_view();

    assert!(session.active_view().is_full());
    assert_eq!(session.view_messages().len(), session.history().len());
    assert_eq!(session.history().len(), 2);
}

#[test]
fn compression_emission_guard_is_single_shot_per_version() {
    let mut session = ConversationSession::new();
    session.add_message(user("hello"));
    let v = session.conversation_version();

    assert!(session.should_emit_compression(v));
    session.mark_compression_emitted(v);
    assert!(!session.should_emit_compression(v));

    // A new append re-arms the guard for the new version.
    session.add_message(user("again"));
    let v2 = session.conversation_version();
    assert_ne!(v2, v);
    assert!(session.should_emit_compression(v2));
}

#[test]
fn snapshot_restore_roundtrip() {
    let mut session = ConversationSession::with_token_limit(100);
    session.add_message(user("hello"));
    session.update_estimated_usage(50, 30);
    session.finalize_current_request();
    assert!(session.consume_token_warning(50.0), "80% > 50% fires");

    let snapshot = session.snapshot_state();
    assert!(snapshot.tracker.is_some());
    assert_eq!(snapshot.messages.len(), 1);

    let mut restored = ConversationSession::new();
    restored.restore_state(snapshot);
    assert_eq!(restored.messages().len(), 1);
    assert!(restored.active_view().is_full());
    assert_eq!(restored.view_messages().len(), 1);
    assert_eq!(restored.estimated_total(), session.estimated_total());
    assert_eq!(
        restored.conversation_version(),
        session.conversation_version()
    );
    // The consumed warning must not fire again after restore.
    assert!(!restored.consume_token_warning(50.0));
    assert_eq!(restored.token_usage(), session.token_usage());
}

#[test]
fn token_limit_flow_drives_decisions() {
    let mut session = ConversationSession::with_token_limit(100);
    session.update_estimated_usage(60, 30);
    session.finalize_current_request(); // 90 cumulative
    assert!(!session.is_token_limit_exceeded());
    assert_eq!(session.estimated_total(), 90);
    assert!((session.usage_percentage().unwrap() - 90.0).abs() < f64::EPSILON);

    assert!(session.consume_token_warning(50.0), "90% > 50% fires");
    assert!(!session.consume_token_warning(50.0), "single-shot warning");

    assert!(
        session.consume_limit_exceeded_tier().is_none(),
        "90 <= 100: tier must not fire"
    );
    session.update_estimated_usage(80, 40);
    session.finalize_current_request(); // 210 total = 210% of 100
    assert!(session.is_token_limit_exceeded());
    assert_eq!(
        session.consume_limit_exceeded_tier(),
        Some(4),
        "210% crosses the 200-250% band (tier 4)"
    );
    let version = session.conversation_version();
    assert!(
        session.consume_preflight_warning(version),
        "preflight warning fires once per version"
    );
    assert!(!session.consume_preflight_warning(version));
    assert!(session.consume_preflight_warning(version + 1));
}

#[test]
fn token_limit_zero_disables_checks() {
    let mut session = ConversationSession::new();
    session.update_estimated_usage(10_000, 10_000);
    assert!(!session.is_token_limit_exceeded());
    assert!(session.usage_percentage().is_none());
    assert!(!session.consume_token_warning(50.0));
    assert!(session.consume_limit_exceeded_tier().is_none());
}

#[test]
fn cost_track_merges_stream_usage_and_finalizes() {
    let mut session = ConversationSession::new();
    let usage = RequestUsage {
        prompt_tokens: 10,
        completion_tokens: 5,
        total_tokens: 15,
        reasoning_tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
        cache_write_5m_tokens: None,
        cache_write_1h_tokens: None,
        total_cost: Some(0.01),
        model: Some("gpt-4o".to_string()),
    };
    session.accumulate_stream_usage(&usage);
    assert_eq!(session.current_request_usage().total_tokens, 15);

    session.finalize_current_request();
    let stats = session.token_usage_stats().expect("usage recorded");
    assert_eq!(stats.total_tokens, 15);
    assert_eq!(session.token_usage(), 15);
    assert_eq!(stats.total_cost, Some(0.01));

    // Estimate track stays separate from the cost track.
    assert_eq!(session.estimated_total(), 0);
}

#[test]
fn cost_and_decision_tracks_stay_separate() {
    let mut session = ConversationSession::new();
    let stats = TokenUsageStats {
        prompt_tokens: 100,
        completion_tokens: 50,
        total_tokens: 150,
        reasoning_tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
        cache_write_5m_tokens: None,
        cache_write_1h_tokens: None,
        prompt_tokens_cost: None,
        completion_tokens_cost: None,
        total_cost: Some(0.005),
        provider_total: None,
        audio_input_seconds: None,
        audio_output_characters: None,
    };
    session.update_token_usage(&stats);
    // Real usage is present, but the decision track still queues the
    // estimated size of the request.
    session.accumulate_estimated_usage(90, 45);
    session.finalize_current_request();

    assert_eq!(
        session.token_usage_stats().unwrap().total_tokens,
        150,
        "cost track keeps the real provider usage"
    );
    assert_eq!(
        session.estimated_total(),
        135,
        "decision track keeps the estimate"
    );
    assert_eq!(
        session.billed_total(),
        150,
        "task-budget track prefers the provider usage"
    );
}

fn raw_block(id: &str, start: u64, end: u64) -> CompressionBlock {
    CompressionBlock {
        block_id: id.to_string(),
        state: BlockState::Raw,
        topic: String::new(),
        summary_message_id: String::new(),
        spans: vec![SeqRange { start, end }],
        merged_blocks: Vec::new(),
        size_tokens: 3000,
        source_tokens: 3000,
        repress_count: 0,
        active: true,
        created_at: 0,
        compressed_at: None,
    }
}

#[test]
fn single_summary_strategy_skips_block_sync() {
    let mut single = crate::compaction::builtin_compaction_limits();
    single.strategy = Some(crate::compaction::SINGLE_SUMMARY_STRATEGY_NAME.to_string());
    let mut session = ConversationSession::new();
    session.set_compaction_window(100_000, &single);
    assert!(!session.block_tracking_enabled());
    for i in 0..4 {
        session.add_message(user(&format!("message {i}")));
    }
    assert!(session.compaction_blocks().is_empty());
    // Threshold gating still works: the hot estimate is maintained.
    session.refresh_hot_estimate();
    assert!(session.compaction_state().hot_tokens > 0);
    assert_eq!(session.view_messages().len(), 4);

    let mut layered = ConversationSession::new();
    layered.set_compaction_window(100_000, &crate::compaction::builtin_compaction_limits());
    assert!(layered.block_tracking_enabled());
    for i in 0..4 {
        layered.add_message(user(&format!("message {i}")));
    }
    assert_eq!(layered.compaction_blocks().len(), 1);
}

#[test]
fn refreeze_recomputes_hot_and_block_sizes_on_the_new_scale() {
    // A large per-message overhead separates the frozen scale from the
    // built-in one: after re-freezing, the hot estimate, the raw block
    // size and a checkpoint restore must all agree on the new scale.
    let mut session = ConversationSession::new();
    session.set_compaction_window(100_000, &crate::compaction::builtin_compaction_limits());
    for i in 0..4 {
        session.add_message(user(&format!("message {i} with some body text")));
    }
    session.refresh_hot_estimate();
    let builtin_hot = session.compaction_state().hot_tokens;
    let builtin_block = session.compaction_blocks()[0].size_tokens;
    assert!(builtin_hot > 0 && builtin_block > 0);

    let config = wf_types::llm::TokenEstimationConfig {
        message_overhead: Some(500),
        ..Default::default()
    };
    session.freeze_estimator(Some(&config));
    let estimator = wf_llm::TokenEstimator::from_config(&config);
    let expected_hot = wf_llm::count::estimate_messages_with(session.messages(), &estimator) as u64;
    assert_eq!(session.compaction_state().hot_tokens, expected_hot);
    assert_eq!(session.view_token_estimate(), expected_hot);
    assert_eq!(
        session.compaction_blocks()[0].size_tokens,
        expected_hot,
        "the raw block covers every stored message, so its size is the hot estimate"
    );
    assert!(expected_hot > builtin_hot + 4 * 400);
    assert_eq!(
        session.compaction_state().token_estimation.as_ref(),
        Some(&config),
        "the frozen config persists with the compaction state"
    );

    // Checkpoint restore derives the same scale from the persisted
    // config without an explicit re-freeze.
    let snapshot = session.snapshot_state();
    let mut restored = ConversationSession::new();
    restored.restore_state(snapshot);
    assert_eq!(
        restored.estimator().tokenizer_id(),
        session.estimator().tokenizer_id()
    );
    assert_eq!(
        restored.view_token_estimate(),
        expected_hot,
        "restored sessions keep measuring on the frozen scale"
    );
}

#[test]
fn applied_drops_leave_the_block_table() {
    let mut session = ConversationSession::new();
    for i in 0..6 {
        session.add_message(user(&format!("message {i}")));
    }
    session.state.compaction.blocks = vec![raw_block("b0000", 0, 2), raw_block("b0001", 3, 5)];
    session.state.compaction.synced_through_seq = 5;
    session.set_pending_compaction(Vec::new(), vec!["b0001".to_string()]);
    let summary = Message::system_text("summary of b0000".to_string());
    let outcome = BlockOutcome {
        block_id: "b0000".to_string(),
        summary_message_id: summary.id.clone(),
        archive_refs: Vec::new(),
    };
    session.apply_compaction_result(
        vec![summary],
        std::slice::from_ref(&outcome),
        &crate::compaction::builtin_compaction_limits(),
    );
    let blocks = &session.state.compaction.blocks;
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].block_id, "b0000");
    assert_eq!(blocks[0].state, BlockState::Compressed);
}

#[test]
fn recompression_writeback_returns_fold_ratios_only_for_repressed_blocks() {
    let mut session = ConversationSession::new();
    for i in 0..4 {
        session.add_message(user(&format!("message {i}")));
    }
    let mut previous = raw_block("b0000", 0, 1);
    previous.state = BlockState::Compressed;
    previous.summary_message_id = "old-summary".to_string();
    previous.size_tokens = 1_000;
    previous.repress_count = 1;
    let fresh = raw_block("b0001", 2, 3);
    session.state.compaction.blocks = vec![previous, fresh];
    session.state.compaction.synced_through_seq = 3;
    session.set_pending_compaction(
        vec![
            wf_types::message::CompactionPlanItem {
                block_id: "b0000".to_string(),
                start: 0,
                end: 1,
                depth: 1,
                extra_block_ids: Vec::new(),
            },
            wf_types::message::CompactionPlanItem {
                block_id: "b0001".to_string(),
                start: 2,
                end: 3,
                depth: 0,
                extra_block_ids: Vec::new(),
            },
        ],
        Vec::new(),
    );
    let folded = system_text("folded summary ".repeat(20));
    let fresh_summary = system_text("fresh summary ".repeat(20));
    let outcomes = vec![
        BlockOutcome {
            block_id: "b0000".to_string(),
            summary_message_id: folded.id.clone(),
            archive_refs: Vec::new(),
        },
        BlockOutcome {
            block_id: "b0001".to_string(),
            summary_message_id: fresh_summary.id.clone(),
            archive_refs: Vec::new(),
        },
    ];
    let ratios = session.apply_compaction_result(
        vec![folded, fresh_summary],
        &outcomes,
        &crate::compaction::builtin_compaction_limits(),
    );
    assert_eq!(
        ratios.len(),
        1,
        "only the depth>0 block yields a fold sample"
    );
    let block = session
        .state
        .compaction
        .blocks
        .iter()
        .find(|b| b.block_id == "b0000")
        .expect("repressed block stays");
    let expected = block.size_tokens as f64 / 1_000.0;
    assert!(
        (ratios[0] - expected).abs() < 1e-9,
        "{:?} vs {expected}",
        ratios
    );
    assert!(ratios[0] > 0.0 && ratios[0] < 1.0, "ratio={}", ratios[0]);
}

#[test]
fn handoff_clears_inactive_blocks_but_keeps_index() {
    let mut session = ConversationSession::new();
    for i in 0..4 {
        session.add_message(user(&format!("message {i}")));
    }
    session.state.compaction.blocks = vec![raw_block("b0000", 0, 3)];
    session.state.compaction.synced_through_seq = 3;
    let document = Message::system_text("handoff document".to_string());
    let index = vec![IndexEntry {
        block_id: "b0000".to_string(),
        topic: "t".to_string(),
        time_range: "0..=3".to_string(),
        archive_ref: "a:blob".to_string(),
        keywords: Vec::new(),
        size_tokens: 3000,
    }];
    session.enter_handoff(document, index, "TEST", None, 2);
    assert!(session.state.compaction.blocks.is_empty());
    let handoff = session
        .state
        .compaction
        .handoff
        .as_ref()
        .expect("handoff artifact stays");
    assert_eq!(handoff.index.len(), 1);
    assert_eq!(handoff.index[0].archive_ref, "a:blob");
    assert_eq!(session.compaction_mode(), CompactionMode::Handoff);
    // Later appends sync as fresh raw blocks without resurrecting
    // the archived intervals.
    session.add_message(user("after handoff"));
    assert_eq!(session.state.compaction.blocks.len(), 1);
    assert_eq!(
        session.state.compaction.blocks[0].spans,
        vec![SeqRange { start: 5, end: 5 }]
    );
}

#[test]
fn estimated_usage_fills_cost_track_when_provider_reports_none() {
    let mut session = ConversationSession::new();
    session.update_estimated_usage(90, 45);
    session.finalize_current_request();
    assert_eq!(session.token_usage_stats().unwrap().total_tokens, 135);
    assert_eq!(session.estimated_total(), 135);
    assert_eq!(session.token_usage(), 135);
}

#[test]
fn reset_clears_messages_and_tracking() {
    let mut session = ConversationSession::with_token_limit(100);
    session.add_message(user("hello"));
    session.update_estimated_usage(50, 50);
    session.finalize_current_request();
    session.reset();

    assert!(session.messages().is_empty());
    assert_eq!(session.estimated_total(), 0);
    assert_eq!(session.token_usage(), 0);
    assert_eq!(session.conversation_version(), 0);
    assert_eq!(session.token_limit(), 100, "limit survives reset");
}

#[test]
fn message_stream_usage_converts_to_request_usage() {
    let usage: RequestUsage = MessageStreamUsage {
        usage: TokenUsageStats {
            prompt_tokens: 7,
            completion_tokens: 3,
            total_tokens: 10,
            reasoning_tokens: Some(1),
            cache_read_tokens: Some(4),
            cache_write_tokens: Some(5),
            cache_write_5m_tokens: Some(3),
            cache_write_1h_tokens: Some(2),
            prompt_tokens_cost: None,
            completion_tokens_cost: None,
            total_cost: Some(0.002),
            provider_total: None,
            audio_input_seconds: None,
            audio_output_characters: None,
        },
    }
    .into();
    assert_eq!(usage.prompt_tokens, 7);
    assert_eq!(usage.total_tokens, 10);
    assert_eq!(usage.reasoning_tokens, Some(1));
    assert_eq!(usage.cache_read_tokens, Some(4));
    assert_eq!(usage.cache_write_tokens, Some(5));
    assert_eq!(usage.total_cost, Some(0.002));
}

#[test]
fn serde_roundtrip_of_conversation_state() {
    let mut session = ConversationSession::with_token_limit(1000);
    session.add_message(user("hello"));
    session.add_message(system_text("be helpful"));
    session.add_message(tool_result_message("call_1", "result"));
    session.update_estimated_usage(10, 20);
    session.finalize_current_request();

    let json = serde_json::to_string(&session.snapshot_state()).unwrap();
    let decoded: ConversationState = serde_json::from_str(&json).unwrap();
    let mut restored = ConversationSession::new();
    restored.restore_state(decoded);
    assert_eq!(restored.messages().len(), 3);
    assert_eq!(restored.estimated_total(), 30);
    assert_eq!(restored.token_usage(), 30);
}

#[test]
fn seq_coordinates_stay_stable_and_monotonic() {
    let mut session = ConversationSession::new();
    session.add_message(user("a"));
    session.add_message(user("b"));
    session.add_message(user("c"));
    assert_eq!(session.history().len(), session.message_seqs().len());
    assert_eq!(session.message_seqs(), &[0, 1, 2]);
    assert_eq!(session.seq_range(), Some((0, 2)));
    session.compress_with_tail(vec![user("summary")], 1);
    assert_eq!(session.history().len(), session.message_seqs().len());
    assert_eq!(session.message_seqs(), &[0, 1, 2, 3]);
    assert_eq!(session.next_seq(), 4);
}

#[test]
fn branch_prefix_leaves_source_untouched() {
    let mut session = ConversationSession::new();
    session.add_message(user("a"));
    session.add_message(user("b"));
    session.add_message(user("c"));
    let branch = session
        .branch_state_through_seq(1, MessageView::Full)
        .expect("seq present");
    assert_eq!(branch.messages.len(), 2);
    assert_eq!(branch.seqs, vec![0, 1]);
    assert_eq!(session.history().len(), 3);
    assert_eq!(session.message_seqs(), &[0, 1, 2]);
    let prefix = session.prefix_through_seq(1).expect("seq present");
    assert_eq!(prefix.len(), 2);
}

#[test]
fn range_view_resolves_against_session_coordinates() {
    let mut session = ConversationSession::new();
    session.add_message(user("a"));
    session.add_message(user("b"));
    session.add_message(user("c"));
    session.state.active_view = MessageView::Range {
        start_seq: 1,
        end_seq: 2,
    };
    let view = session.view_messages();
    assert_eq!(view.len(), 2);
    assert_eq!(view[0], session.history()[1]);
}

#[test]
fn replace_range_narrows_view_and_records_archive() {
    let mut session = ConversationSession::new();
    for i in 0..4 {
        session.add_message(user(&format!("message {i}")));
    }
    let version = session.conversation_version();
    let summary = system_text("summary of 0..2".to_string());

    // Real sequence bounds succeed: raw history is retained, the view is
    // the head summary plus the raw tail, the archive is recorded and the
    // version advances.
    let pruned = session.replace_range_with_view(0, 2, summary.clone(), "archive://0-2");
    assert!(pruned.is_some());
    assert_eq!(session.history().len(), 5, "raw history is append-only");
    let view = session.view_messages();
    assert_eq!(view.len(), 2);
    // The stored auto summary carries the fold marker binding it to its
    // anchor, so only identity and text are compared here.
    assert_eq!(view[0].id, summary.id);
    assert_eq!(text_of(&view[0]), "summary of 0..2");
    assert_eq!(text_of(&view[1]), "message 3");
    assert!(session.conversation_version() > version);
    assert_eq!(
        session.state.compaction.replacement_archives,
        vec![(0, 2, "archive://0-2".to_string())]
    );
    // Reversible: dropping the view restores the whole history.
    session.restore_full_view();
    assert_eq!(session.view_messages().len(), 5);
}

#[test]
fn replace_range_rejects_inverted_or_unknown_sequences() {
    let mut session = ConversationSession::new();
    session.add_message(user("a"));
    session.add_message(user("b"));
    let before = session.conversation_version();
    let summary = system_text("s".to_string());
    // Inverted range and unknown sequence are both rejected without a write.
    assert!(session
        .replace_range_with_view(1, 0, summary.clone(), "x")
        .is_none());
    assert!(session
        .replace_range_with_view(0, 99, summary, "x")
        .is_none());
    assert_eq!(session.conversation_version(), before);
    assert_eq!(session.history().len(), 2);
    assert!(session.state.compaction.replacement_archives.is_empty());
}

#[test]
fn anchor_range_projects_summary_plus_tail() {
    let mut session = ConversationSession::new();
    for text in ["one", "two", "three", "four"] {
        session.add_message(user(text));
    }
    let id = session
        .anchor_range(1, 2, "middle settled".to_string(), "tester".to_string())
        .expect("anchor accepted");
    assert_eq!(session.anchors().len(), 1);
    assert_eq!(session.anchors()[0].id, id);
    // History is append-only: four originals plus the summary.
    assert_eq!(session.history().len(), 5);
    let view = session.view_messages();
    assert_eq!(view.len(), 3);
    assert_eq!(text_of(&view[0]), "one");
    assert_eq!(text_of(&view[1]), "middle settled");
    assert_eq!(text_of(&view[2]), "four");
    // New appends extend the raw tail past the anchor.
    session.add_message(user("five"));
    let view = session.view_messages();
    assert_eq!(view.len(), 4);
    assert_eq!(text_of(&view[3]), "five");
}

#[test]
fn anchor_range_rejects_bad_input() {
    let mut session = ConversationSession::new();
    for text in ["one", "two", "three"] {
        session.add_message(user(text));
    }
    assert!(session
        .anchor_range(0, 5, "x".to_string(), "t".to_string())
        .is_err());
    assert!(session
        .anchor_range(2, 1, "x".to_string(), "t".to_string())
        .is_err());
    assert!(session
        .anchor_range(0, 1, "  ".to_string(), "t".to_string())
        .is_err());
    session
        .anchor_range(0, 1, "first".to_string(), "t".to_string())
        .expect("first anchor accepted");
    assert!(session
        .anchor_range(1, 2, "overlap".to_string(), "t".to_string())
        .is_err());
    session
        .anchor_range(2, 2, "second".to_string(), "t".to_string())
        .expect("adjacent anchor accepted");
    assert_eq!(session.anchors().len(), 2);
}

#[test]
fn remove_anchor_restores_the_raw_range() {
    let mut session = ConversationSession::new();
    for text in ["one", "two", "three"] {
        session.add_message(user(text));
    }
    let id = session
        .anchor_range(0, 1, "head settled".to_string(), "t".to_string())
        .expect("anchor accepted");
    assert_eq!(session.view_messages().len(), 2);
    assert!(session.remove_anchor(&id));
    assert!(!session.remove_anchor(&id));
    let view = session.view_messages();
    assert_eq!(view.len(), 3);
    assert_eq!(text_of(&view[0]), "one");
}

#[test]
fn auto_replace_prunes_covered_anchors_and_composes_with_later_ones() {
    let mut session = ConversationSession::new();
    for text in ["one", "two", "three", "four"] {
        session.add_message(user(text));
    }
    session
        .anchor_range(0, 0, "first settled".to_string(), "t".to_string())
        .expect("anchor accepted");
    session
        .anchor_range(2, 2, "third settled".to_string(), "t".to_string())
        .expect("anchor accepted");
    let first_id = session.anchors()[0].id.clone();
    let pruned = session.replace_range_with_view(0, 1, user("auto"), "archive");
    assert_eq!(pruned, Some(vec![first_id]));

    // The covered manual anchor is gone; the later one composes after the
    // head auto segment in the unified fold table.
    assert_eq!(session.anchors().len(), 2);
    assert!(session.anchors()[0].is_auto() || session.anchors()[1].is_auto());
    let view = session.view_messages();
    assert_eq!(view.len(), 3);
    assert_eq!(text_of(&view[0]), "auto");
    assert_eq!(text_of(&view[1]), "third settled");
    assert_eq!(text_of(&view[2]), "four");
}

#[test]
fn auto_replace_absorbs_straddling_anchor() {
    let mut session = ConversationSession::new();
    for text in ["one", "two", "three", "four"] {
        session.add_message(user(text));
    }
    let manual_id = session
        .anchor_range(0, 1, "head settled".to_string(), "t".to_string())
        .expect("anchor accepted");
    // The new interval starts inside the manual one, so the interval expands
    // to absorb it instead of double-covering the shared sequence.
    let pruned = session.replace_range_with_view(1, 2, user("auto"), "archive");
    assert_eq!(pruned, Some(vec![manual_id]));
    assert_eq!(session.anchors().len(), 1);
    let auto = &session.anchors()[0];
    assert!(auto.is_auto());
    assert_eq!(auto.seq_range(), Some((0, 2)));
}

#[test]
fn auto_replace_rejected_when_covered_by_settled_anchor() {
    let mut session = ConversationSession::new();
    for text in ["one", "two", "three", "four"] {
        session.add_message(user(text));
    }
    session
        .anchor_range(0, 2, "head settled".to_string(), "t".to_string())
        .expect("anchor accepted");
    let before = session.history().len();
    assert!(session
        .replace_range_with_view(1, 1, user("auto"), "archive")
        .is_none());
    assert_eq!(session.anchors().len(), 1);
    assert_eq!(session.history().len(), before);
}

#[test]
fn handoff_exit_rebuilds_manual_segments() {
    let mut session = ConversationSession::new();
    for text in ["one", "two", "three"] {
        session.add_message(user(text));
    }
    session
        .anchor_range(0, 1, "head settled".to_string(), "t".to_string())
        .expect("anchor accepted");
    session.enter_handoff(
        system_text("handoff".to_string()),
        Vec::new(),
        "test",
        None,
        2,
    );
    assert_eq!(session.compaction_mode(), CompactionMode::Handoff);
    assert!(session.try_exit_handoff(0, 2));
    assert_eq!(session.compaction_mode(), CompactionMode::Normal);
    let view = session.view_messages();
    assert!(view.iter().any(|m| text_of(m) == "head settled"));
}

fn text_of(message: &Message) -> String {
    wf_types::message::text_of_content(&message.content)
}

#[test]
fn message_ids_resolve_to_stable_sequence_ranges() {
    let mut session = ConversationSession::new();
    for text in ["one", "two", "three"] {
        session.add_message(user(text));
    }
    let ids: Vec<String> = session.history().iter().map(|m| m.id.clone()).collect();
    assert_eq!(
        session.message_seq_range(Some(&ids[0]), &ids[1]),
        Ok((0, 1))
    );
    assert_eq!(session.message_seq_range(None, &ids[2]), Ok((0, 2)));
    assert!(session.message_seq_range(Some(&ids[2]), &ids[0]).is_err());
    assert!(session.message_seq_range(None, "missing").is_err());
    assert_eq!(session.message_id_of_seq(1), Some(ids[1].clone()));
    assert_eq!(session.message_id_of_seq(99), None);
}
