//! Throughput guard for one compaction settlement: threshold decision
//! plus plan construction over a snapshot with several hundred blocks.
//! The plan builder sorts blocks and prices every snapshot message, so
//! it is the step most likely to regress when block tables grow.

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion};
use wf_execution_shared::compaction::plan::build_plan;
use wf_execution_shared::compaction::budget::resolve_compaction_thresholds;
use wf_llm::TokenEstimator;
use wf_types::config::limits::CompactionLimits;
use wf_types::message::{
    BlockState, CompactionState, CompressionBlock, Message, MessageContentValue, MessageRole,
    MessageView, SeqRange,
};

fn limits() -> CompactionLimits {
    CompactionLimits {
        h_target_ratio: Some(0.30),
        t_handoff_ratio: Some(0.55),
        t_compact_ratio: Some(0.70),
        t_hard_ratio: Some(0.85),
        r_repress: None,
        r_min_range: None,
        k_repress: None,
        recent_raw_turns: None,
        tool_distill: None,
        file_dedup: None,
        plan_max_items: None,
        summary_call_budget_tokens: None,
        strategy: Some("builtin".to_string()),
        engine: None,
        engine_config: None,
    }
}

fn message(id: &str, tokens: usize) -> Message {
    Message {
        id: id.to_string(),
        role: MessageRole::User,
        content: MessageContentValue::Text("a".repeat(tokens * 4)),
        timestamp: 0,
        tool_call_id: None,
        tool_name: None,
        tool_calls: None,
        thinking: None,
        thinking_signature: None,
        metadata: None,
    }
}

fn bench_settlement(c: &mut Criterion) {
    let limits = limits();
    let window = 256_000u64;
    let blocks: Vec<CompressionBlock> = (0..300u64)
        .map(|i| CompressionBlock {
            block_id: format!("b{i:04}"),
            state: BlockState::Raw,
            topic: String::new(),
            summary_message_id: String::new(),
            spans: vec![SeqRange {
                start: i,
                end: i,
            }],
            merged_blocks: Vec::new(),
            size_tokens: 600,
            source_tokens: 600,
            repress_count: 0,
            active: true,
            created_at: 0,
            compressed_at: None,
        })
        .collect();
    let state = CompactionState {
        window_tokens: window,
        thresholds: resolve_compaction_thresholds(window, &limits),
        blocks,
        ..Default::default()
    };
    let messages: Vec<Message> = (0..300)
        .map(|i| message(&format!("m{i}"), 600))
        .collect();
    let seqs: Vec<u64> = (0..300).collect();
    let estimator = TokenEstimator::default();
    let hot = 180_000u64;

    c.bench_function("build_plan_300_blocks", |b| {
        b.iter(|| {
            let plan = build_plan(
                black_box(&state),
                black_box(&MessageView::Full),
                black_box(&messages),
                black_box(&messages),
                black_box(&seqs),
                black_box(hot),
                black_box(&limits),
                black_box(false),
                black_box(&estimator),
            );
            black_box(plan.freed_tokens)
        })
    });
}

criterion_group!(benches, bench_settlement);
criterion_main!(benches);
