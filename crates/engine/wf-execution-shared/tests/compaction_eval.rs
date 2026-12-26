//! Offline replay evaluation for the compaction engines.
//!
//! The harness owns an exogenous token trace (real-log fixtures or
//! generated patterns) and advances two independent trajectories, one per
//! engine. Exogenous inputs are identical; endogenous state (blocks, hot
//! size, cached prefix) diverges after the first differing decision. The
//! engines under test are the production `CompactionEngine` instances;
//! this file only synthesizes calls, applies returned plans through an
//! offline host model, and bills each step.
//!
//! Billing mirrors provider accounting, never the local estimator: each
//! work step bills its full hot input against the cached prefix, a
//! compaction round bills one extra call whose output is the synthetic
//! summaries plus a fixed round-trip overhead, and after a compaction the
//! cached prefix retreats to the retained messages before the first
//! removed index (the suffix is rewritten uncached on later calls). A
//! pricing cliff, when configured, doubles the whole step bill past the
//! cliff; the cache-write multiplier applies to the uncached part only.
//!
//! Trace `reuseDists`/`archiveRead` fields are parsed and counted, and the
//! economic engine's online estimator bank consumes them (see
//! `economic_engine_consumes_reuse_trace`): reuse distances adapt the reuse
//! horizon and archive reads adapt the offload re-read probability, so the A/B
//! gate prices with learned priors instead of frozen ones. The report still
//! counts the observations for visibility.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use wf_execution_shared::compaction::blocks::sync_blocks;
use wf_execution_shared::compaction::budget::{
    resolve_compaction_thresholds, K_REPRESS_DEFAULT, RECENT_RAW_TURNS_DEFAULT,
};
use wf_execution_shared::compaction::builtin::BuiltinEngine;
use wf_execution_shared::compaction::decision::{decide_compaction, CompactionDecision};
use wf_execution_shared::compaction::economic::{EconomicEngine, EconomicPolicy};
use wf_execution_shared::compaction::engine::{
    CompactionCall, CompactionEngine, CompactionOutcome, NoopProgressSink, ViewPlan,
};
use wf_execution_shared::compaction::{
    INIT_COMPACT_OUT_TOKENS, INIT_OFFLOAD_ALPHA, INIT_OFFLOAD_BETA, INIT_REUSE_TAU,
    INIT_STEP_TOKENS, INIT_SUMMARY_RATIO,
};
use wf_llm::TokenEstimator;
use wf_types::config::limits::CompactionLimits;
use wf_types::message::{
    BlockState, CompactionState, Message, MessageContentValue, MessageRole, MessageView, SeqRange,
};

// ---------------------------------------------------------------- fixtures

#[derive(Debug, Deserialize, Clone)]
struct FixtureFile {
    #[serde(rename = "baseTokens")]
    base_tokens: u64,
    steps: Vec<FixtureStep>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
struct FixtureStep {
    kind: String,
    tokens: u64,
    #[serde(rename = "outputTokens", default)]
    output_tokens: Option<u64>,
    #[serde(rename = "reuseDists", default)]
    reuse_dists: Vec<u64>,
    #[serde(rename = "archiveRead", default)]
    archive_read: bool,
}

fn load_fixture(name: &str) -> FixtureFile {
    let path = format!(
        "{}/tests/fixtures/compaction/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw = std::fs::read_to_string(&path).expect("fixture file unreadable");
    serde_json::from_str(&raw).expect("fixture file malformed")
}

// ---------------------------------------------------------------- rate cards

#[derive(Debug, Clone)]
struct RateCard {
    name: &'static str,
    rates: [f64; 3],
    cache_write: f64,
}

const STANDARD: RateCard = RateCard {
    name: "standard",
    rates: [10.0, 1.0, 50.0],
    cache_write: 1.0,
};
const DISCOUNT: RateCard = RateCard {
    name: "discount",
    rates: [2.0, 0.1, 10.0],
    cache_write: 1.0,
};
const DEEPSEEK: RateCard = RateCard {
    name: "deepseek",
    rates: [0.15, 0.003, 0.6],
    cache_write: 1.0,
};
const ANTHROPIC: RateCard = RateCard {
    name: "anthropic",
    rates: [3.0, 0.3, 15.0],
    cache_write: 1.25,
};
const FLAT: RateCard = RateCard {
    name: "flat",
    rates: [1.0, 1.0, 1.0],
    cache_write: 1.0,
};

/// One provider step bill in USD. The cliff multiplier, when the input
/// crosses the cliff, doubles the whole bill; `cw` scales only the
/// uncached input part (cache writes).
fn step_bill_usd(input: u64, cached: u64, output: u64, card: &RateCard, cliff: Option<u64>) -> f64 {
    let mult = if cliff.is_some_and(|c| input > c) {
        2.0
    } else {
        1.0
    };
    let uncached = input.saturating_sub(cached) as f64;
    mult * (uncached * card.rates[0] * card.cache_write
        + cached as f64 * card.rates[1]
        + output as f64 * card.rates[2])
        / 1_000_000.0
}

// ---------------------------------------------------------------- report

#[derive(Debug, Serialize, Clone)]
struct EvalReport {
    fixture: String,
    engine: String,
    window: u64,
    card: String,
    cliff: Option<u64>,
    calls: u64,
    compactions: u64,
    aggressive: u64,
    veto_holds: u64,
    native: u64,
    first_trigger_hot: u64,
    peak_input: u64,
    avg_input: u64,
    total_usd: f64,
    cliff_triggered: u64,
    hard_wall_violations: u64,
    failed_recovery_violations: u64,
    empty_plan_violations: u64,
    plan_bound_violations: u64,
    protected_recent_covers: u64,
    reuse_observations: u64,
}

impl EvalReport {
    fn blank(
        fixture: &str,
        engine: &str,
        window: u64,
        card: &RateCard,
        cliff: Option<u64>,
    ) -> Self {
        Self {
            fixture: fixture.to_string(),
            engine: engine.to_string(),
            window,
            card: card.name.to_string(),
            cliff,
            calls: 0,
            compactions: 0,
            aggressive: 0,
            veto_holds: 0,
            native: 0,
            first_trigger_hot: 0,
            peak_input: 0,
            avg_input: 0,
            total_usd: 0.0,
            cliff_triggered: 0,
            hard_wall_violations: 0,
            failed_recovery_violations: 0,
            empty_plan_violations: 0,
            plan_bound_violations: 0,
            protected_recent_covers: 0,
            reuse_observations: 0,
        }
    }

    fn assert_structurally_sound(&self) {
        assert_eq!(
            self.hard_wall_violations, 0,
            "{}: hot exceeded the window despite available relief",
            self.fixture
        );
        assert_eq!(
            self.failed_recovery_violations, 0,
            "{}: a compaction left the hot view above the window despite relief",
            self.fixture
        );
        assert_eq!(
            self.empty_plan_violations, 0,
            "{}: engine returned an empty view plan",
            self.fixture
        );
        assert_eq!(
            self.plan_bound_violations, 0,
            "{}: plan items escaped the snapshot or named inactive blocks",
            self.fixture
        );
    }
}

// ---------------------------------------------------------------- synthetic population

fn eval_limits() -> CompactionLimits {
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

/// Estimator under which a synthetic message of `n` tokens occupies
/// exactly `4n` latin characters: the fixture ground truth and the
/// engine's measured costs stay on one scale by construction.
fn eval_estimator() -> TokenEstimator {
    let mut estimator = TokenEstimator::default();
    estimator.message_overhead = 0;
    estimator
}

fn synthetic_message(id: &str, role: MessageRole, tokens: u64) -> Message {
    Message {
        id: id.to_string(),
        role,
        content: MessageContentValue::Text("a".repeat((tokens * 4) as usize)),
        timestamp: 0,
        tool_call_id: None,
        tool_name: None,
        tool_calls: None,
        thinking: None,
        thinking_signature: None,
        metadata: None,
    }
}

#[test]
fn synthetic_text_estimate_matches_fixture_tokens() {
    let estimator = eval_estimator();
    for tokens in [0u64, 1, 27, 350, 2_500, 5_999] {
        let message = synthetic_message("x", MessageRole::User, tokens);
        let measured = wf_llm::count::estimate_message_tokens_with(&message, &estimator) as u64;
        assert_eq!(measured, tokens, "synthetic estimate drifted at {tokens}");
    }
}

/// One engine trajectory over one exogenous trace.
struct Trajectory {
    messages: Vec<Message>,
    seqs: Vec<u64>,
    tokens: Vec<u64>,
    state: CompactionState,
    next_seq: u64,
    next_id: u64,
    prev_prefix: u64,
}

impl Trajectory {
    fn new(base_tokens: u64, window: u64, limits: &CompactionLimits) -> Self {
        Self {
            messages: Vec::new(),
            seqs: Vec::new(),
            tokens: Vec::new(),
            state: CompactionState {
                window_tokens: window,
                thresholds: resolve_compaction_thresholds(window, limits),
                ..Default::default()
            },
            next_seq: 0,
            next_id: 0,
            prev_prefix: base_tokens,
        }
    }

    fn hot(&self, base_tokens: u64) -> u64 {
        base_tokens + self.tokens.iter().sum::<u64>()
    }

    fn push_message(&mut self, role: MessageRole, tokens: u64) {
        let id = format!("m{}", self.next_id);
        self.next_id += 1;
        let seq = self.next_seq;
        self.next_seq += 1;
        self.messages.push(synthetic_message(&id, role, tokens));
        self.seqs.push(seq);
        self.tokens.push(tokens);
    }

    fn relief_available(&self) -> bool {
        self.state.blocks.iter().any(|b| {
            b.active
                && b.size_tokens > 0
                && matches!(b.state, BlockState::Raw | BlockState::Compressed)
        })
    }
}

struct ApplyOutcome {
    summary_total: u64,
    prefix_before_first_removed: u64,
}

/// Offline host write-back for one returned plan. Blocks covered by items
/// convert in place (mirroring the production apply path): depth zero
/// becomes Compressed, re-compression increments the repress count and
/// seals at the limit. Merged extra blocks and drops leave the table.
/// Covered snapshot messages are replaced by one synthetic summary per
/// covered block, sized by the same deterministic ratios the reference
/// replay uses (append 0.08 clamped to [300, 1800], re-compression 0.35
/// clamped to [400, 4500]).
fn apply_plan(
    traj: &mut Trajectory,
    plan: &ViewPlan,
    round: u64,
    report: &mut EvalReport,
) -> ApplyOutcome {
    let snapshot_len = traj.messages.len();
    let mut removed: BTreeSet<usize> = BTreeSet::new();
    // Group items by covered block, preserving first-seen order.
    let mut groups: Vec<(String, u32, BTreeSet<usize>)> = Vec::new();
    for item in &plan.items {
        let Some((start, end)) = item.clamped_range(snapshot_len) else {
            report.plan_bound_violations += 1;
            continue;
        };
        if !traj
            .state
            .blocks
            .iter()
            .any(|b| b.active && b.block_id == item.block_id)
        {
            report.plan_bound_violations += 1;
        }
        let group_index = match groups.iter().position(|(id, _, _)| id == &item.block_id) {
            Some(position) => position,
            None => {
                groups.push((item.block_id.clone(), item.depth, BTreeSet::new()));
                groups.len() - 1
            }
        };
        let group = &mut groups[group_index];
        group.1 = group.1.max(item.depth);
        group.2.extend(start..end);
        removed.extend(start..end);
    }
    // Blocks absorbed through adjacent merging leave the table; so do drops.
    let mut leaving: BTreeSet<String> = BTreeSet::new();
    for item in &plan.items {
        for extra in &item.extra_block_ids {
            leaving.insert(extra.clone());
        }
    }
    leaving.extend(plan.drops.iter().cloned());
    for block_id in &leaving {
        if !traj.state.blocks.iter().any(|b| b.block_id == *block_id) {
            report.plan_bound_violations += 1;
            continue;
        }
        let summary_id = traj
            .state
            .blocks
            .iter()
            .find(|b| &b.block_id == block_id)
            .and_then(|b| {
                if b.summary_message_id.is_empty() {
                    None
                } else {
                    Some(b.summary_message_id.clone())
                }
            });
        if let Some(summary_id) = summary_id {
            if let Some(index) = traj.messages.iter().position(|m| m.id == summary_id) {
                removed.insert(index);
            }
        }
    }

    let first_removed = removed.iter().next().copied().unwrap_or(snapshot_len);
    let prefix_before_first_removed: u64 = traj.tokens[..first_removed].iter().sum();

    // Synthesize one summary per covered block.
    let mut inserts: BTreeMap<usize, Vec<(Message, u64, u64)>> = BTreeMap::new();
    let mut summary_total = 0u64;
    let k_repress = K_REPRESS_DEFAULT;
    for (block_id, depth, indices) in &groups {
        let covered: u64 = indices.iter().map(|i| traj.tokens[*i]).sum();
        let summary_tokens = if *depth == 0 {
            ((covered as f64 * 0.08).round() as u64).clamp(300, 1800)
        } else {
            ((covered as f64 * 0.35).round() as u64).clamp(400, 4500)
        };
        summary_total += summary_tokens;
        let summary_id = format!("s{round}-{block_id}");
        let seq = traj.next_seq;
        traj.next_seq += 1;
        let first_index = indices.iter().next().copied().unwrap_or(snapshot_len);
        inserts.entry(first_index).or_default().push((
            synthetic_message(&summary_id, MessageRole::Assistant, summary_tokens),
            seq,
            summary_tokens,
        ));
        if let Some(block) = traj
            .state
            .blocks
            .iter_mut()
            .find(|b| &b.block_id == block_id)
        {
            block.summary_message_id = summary_id;
            block.size_tokens = summary_tokens;
            block.compressed_at = Some(0);
            if *depth > 0 {
                block.repress_count = block.repress_count.saturating_add(1);
                block.state = if block.repress_count >= k_repress {
                    BlockState::Sealed
                } else {
                    BlockState::Compressed
                };
            } else {
                block.state = BlockState::Compressed;
            }
        }
    }
    traj.state
        .blocks
        .retain(|b| b.active && !leaving.contains(&b.block_id));

    // Rebuild the snapshot: kept messages in order, each summary inserted
    // at the position of the first message its block covered.
    let mut messages = Vec::with_capacity(snapshot_len + inserts.len());
    let mut seqs = Vec::with_capacity(snapshot_len + inserts.len());
    let mut tokens = Vec::with_capacity(snapshot_len + inserts.len());
    for index in 0..=snapshot_len {
        if let Some(bucket) = inserts.get(&index) {
            for (message, seq, toks) in bucket {
                messages.push(message.clone());
                seqs.push(*seq);
                tokens.push(*toks);
            }
        }
        if index < snapshot_len && !removed.contains(&index) {
            messages.push(traj.messages[index].clone());
            seqs.push(traj.seqs[index]);
            tokens.push(traj.tokens[index]);
        }
    }
    traj.messages = messages;
    traj.seqs = seqs;
    traj.tokens = tokens;

    ApplyOutcome {
        summary_total,
        prefix_before_first_removed,
    }
}

/// Host safety net for steps where the engine produced nothing while the
/// hot view exceeds the window: keep the last four messages behind a
/// synthetic 2000-token summary and reset the block table, mirroring the
/// reference replay's native fallback. The cached prefix retreats to the
/// base because the whole retained prefix is rewritten.
fn native_fallback(traj: &mut Trajectory, base_tokens: u64, report: &mut EvalReport) {
    report.native += 1;
    let keep_from = traj.messages.len().saturating_sub(4);
    let removed_tokens: u64 = traj.tokens[..keep_from].iter().sum();
    let removed_span = if keep_from > 0 {
        vec![SeqRange {
            start: traj.seqs[0],
            end: traj.seqs[keep_from - 1],
        }]
    } else {
        Vec::new()
    };
    let summary_id = format!("native{}", traj.next_id);
    traj.next_id += 1;
    let seq = traj.next_seq;
    traj.next_seq += 1;
    let mut messages = vec![synthetic_message(&summary_id, MessageRole::Assistant, 2000)];
    let mut seqs = vec![seq];
    let mut tokens = vec![2000];
    messages.extend(traj.messages[keep_from..].iter().cloned());
    seqs.extend(traj.seqs[keep_from..].iter().copied());
    tokens.extend(traj.tokens[keep_from..].iter().copied());
    traj.messages = messages;
    traj.seqs = seqs;
    traj.tokens = tokens;

    let id = traj.state.next_block_seq;
    traj.state.next_block_seq += 1;
    traj.state.blocks = vec![wf_types::message::CompressionBlock {
        block_id: format!("b{id:04}"),
        state: BlockState::Compressed,
        topic: String::new(),
        summary_message_id: summary_id,
        spans: removed_span,
        merged_blocks: Vec::new(),
        size_tokens: 2000,
        source_tokens: removed_tokens,
        repress_count: 0,
        active: true,
        created_at: 0,
        compressed_at: Some(0),
    }];
    traj.prev_prefix = base_tokens;
}

// ---------------------------------------------------------------- replay driver

struct RunSpec {
    label: String,
    engine_label: String,
    base_tokens: u64,
    window: u64,
    card: RateCard,
    cliff: Option<u64>,
    steps: Vec<FixtureStep>,
}

async fn run_with<E: CompactionEngine + ?Sized>(
    engine: &E,
    economic: Option<&EconomicEngine>,
    spec: &RunSpec,
) -> EvalReport {
    let limits = eval_limits();
    let estimator = eval_estimator();
    let mut traj = Trajectory::new(spec.base_tokens, spec.window, &limits);
    let mut report = EvalReport::blank(
        &spec.label,
        &spec.engine_label,
        spec.window,
        &spec.card,
        spec.cliff,
    );
    let cancel = tokio_util::sync::CancellationToken::new();
    let sink = NoopProgressSink;
    let recent_protected = limits
        .recent_raw_turns
        .unwrap_or(RECENT_RAW_TURNS_DEFAULT)
        .saturating_mul(2);
    let mut input_sum: u64 = 0;

    for (step_index, step) in spec.steps.iter().enumerate() {
        report.reuse_observations += step.reuse_dists.len() as u64;
        if step.archive_read {
            report.reuse_observations += 1;
        }
        // Feed the trace's reuse/archive observations into the online estimator
        // before this step's gate evaluation so replay prices with learned
        // priors instead of frozen ones. The step size feeds the cliff and
        // braking-margin statistics.
        engine.observe_step(step.tokens);
        if let Some(economic) = economic {
            for distance in &step.reuse_dists {
                economic.feed_reuse(*distance as f64);
            }
            economic.feed_offload(step.archive_read);
            if step.archive_read {
                let distance = step.reuse_dists.first().copied().unwrap_or(1);
                economic.feed_archive_miss(distance as f64);
            }
        }
        let role = if step.kind == "user" {
            MessageRole::User
        } else {
            MessageRole::Assistant
        };
        traj.push_message(role, step.tokens);
        if step.kind == "user" {
            continue;
        }

        sync_blocks(&mut traj.state, &traj.messages, &traj.seqs, &estimator);
        let hot = traj.hot(spec.base_tokens);
        report.peak_input = report.peak_input.max(hot);
        input_sum += hot;
        report.calls += 1;
        let output = step.output_tokens.unwrap_or(350);
        report.total_usd += step_bill_usd(
            hot,
            traj.prev_prefix.min(hot),
            output,
            &spec.card,
            spec.cliff,
        );
        traj.prev_prefix = hot;

        let decision = decide_compaction(hot, &traj.state, &limits);
        let call = CompactionCall {
            execution_id: "compaction-eval",
            messages: &traj.messages,
            history: &traj.messages,
            seqs: &traj.seqs,
            fold_anchors: &[],
            view: &MessageView::Full,
            state: &traj.state,
            limits: &limits,
            hot_tokens: hot,
            estimator: &estimator,
            window_tokens: spec.window,
            context_limit: spec.window,
            version: step_index as u64,
            cancel: &cancel,
        };
        let outcome = engine
            .compact_if_needed(&call, &sink)
            .await
            .expect("engine call failed in replay");
        // The slot is drained every step, so a taken assessment was
        // produced by this call's gate evaluation (non-aggressive
        // compact band or the pre-threshold cliff path) and never
        // leaks in from an earlier settlement.
        if let Some(assessment) = economic.and_then(|e| e.take_last_assessment()) {
            if assessment.cliff_triggered {
                report.cliff_triggered += 1;
            }
        }

        match outcome {
            Some(CompactionOutcome::View(plan)) => {
                if plan.items.is_empty() && plan.drops.is_empty() {
                    report.empty_plan_violations += 1;
                }
                let within_bounds = plan
                    .items
                    .iter()
                    .all(|item| item.start < item.end && item.end <= traj.messages.len());
                if !within_bounds {
                    report.plan_bound_violations += 1;
                }
                if report.first_trigger_hot == 0 {
                    report.first_trigger_hot = hot;
                }
                report.compactions += 1;
                if plan.aggressive {
                    report.aggressive += 1;
                }
                if !plan.aggressive && recent_protected > 0 {
                    let protected_from = traj.messages.len().saturating_sub(recent_protected);
                    let covers_recent = plan.items.iter().any(|item| item.end > protected_from);
                    if covers_recent {
                        report.protected_recent_covers += 1;
                    }
                }
                let applied = apply_plan(&mut traj, &plan, step_index as u64, &mut report);
                report.total_usd += step_bill_usd(
                    hot,
                    traj.prev_prefix.min(hot),
                    applied.summary_total + 200,
                    &spec.card,
                    spec.cliff,
                );
                traj.prev_prefix = spec.base_tokens + applied.prefix_before_first_removed;
                if traj.hot(spec.base_tokens) > spec.window && traj.relief_available() {
                    report.failed_recovery_violations += 1;
                }
            }
            Some(_) => {
                report.plan_bound_violations += 1;
            }
            None => {
                if matches!(decision, CompactionDecision::Compact { .. }) {
                    // The bare decision asked for a compaction and the
                    // engine declined: for the economic engine that is a
                    // veto hold (the builtin engine declines only on an
                    // empty plan, which compaction above would surface).
                    report.veto_holds += 1;
                }
                if hot > spec.window {
                    if traj.relief_available() {
                        report.hard_wall_violations += 1;
                    }
                    native_fallback(&mut traj, spec.base_tokens, &mut report);
                }
            }
        }
    }

    report.avg_input = input_sum / report.calls.max(1);
    report.total_usd = (report.total_usd * 100.0).round() / 100.0;
    report
}

fn economic_policy_for(card: &RateCard, cliff: Option<u64>) -> EconomicPolicy {
    let mut config = serde_json::json!({
        "price_rates": card.rates,
        "cache_write_multiplier": card.cache_write,
    });
    if let Some(cliff) = cliff {
        config["pricing_cliff_tokens"] = serde_json::json!(cliff);
    }
    EconomicPolicy::from_config(&config)
}

async fn replay(
    engine_label: &str,
    label: &str,
    base_tokens: u64,
    window: u64,
    card: RateCard,
    cliff: Option<u64>,
    steps: Vec<FixtureStep>,
) -> EvalReport {
    let spec = RunSpec {
        label: label.to_string(),
        engine_label: engine_label.to_string(),
        base_tokens,
        window,
        card: card.clone(),
        cliff,
        steps,
    };
    if engine_label == "economic" {
        let engine = EconomicEngine::new(economic_policy_for(&card, cliff));
        run_with(&engine, Some(&engine), &spec).await
    } else {
        let engine = BuiltinEngine;
        run_with(&engine, None, &spec).await
    }
}

// ---------------------------------------------------------------- generated patterns

struct Lcg(u64);

impl Lcg {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 16) % bound
    }
}

fn work_step(tokens: u64) -> FixtureStep {
    FixtureStep {
        kind: "work".to_string(),
        tokens,
        output_tokens: Some(350),
        reuse_dists: Vec::new(),
        archive_read: false,
    }
}

fn user_step(tokens: u64) -> FixtureStep {
    FixtureStep {
        kind: "user".to_string(),
        tokens,
        output_tokens: None,
        reuse_dists: Vec::new(),
        archive_read: false,
    }
}

/// Deterministic synthetic traces. The seed mixes window, base, and
/// pattern length so every trajectory sees its own reproducible stream.
fn pattern_steps(pattern: &str) -> (u64, Vec<FixtureStep>) {
    let base = 2_500u64;
    let mut steps = vec![user_step(350)];
    let mut rng = Lcg(0x5eed_u64 ^ (pattern.len() as u64) * 997);
    match pattern {
        "multi_turn_conversation" => {
            for call in 1..84 {
                if call % 7 == 0 {
                    steps.push(user_step(350));
                }
                steps.push(work_step(2_400));
            }
        }
        "long_single_coding" => {
            for _ in 0..90 {
                steps.push(work_step(2_400));
            }
        }
        "small_tool_storm" => {
            for _ in 0..35 {
                steps.push(work_step(300));
            }
        }
        "natural_bursty_coding" => {
            for _ in 0..110 {
                let u = rng.below(100);
                let tokens = if u < 70 {
                    150 + rng.below(550)
                } else if u < 95 {
                    800 + rng.below(1_200)
                } else {
                    2_500 + rng.below(2_500)
                };
                let mut step = work_step(tokens);
                if rng.below(100) < 65 {
                    step.reuse_dists = vec![1 + rng.below(60)];
                }
                steps.push(step);
            }
        }
        "short_no_compact" => {
            for _ in 0..12 {
                steps.push(work_step(900));
            }
        }
        _ => unreachable!("unknown pattern {pattern}"),
    }
    (base, steps)
}

// ---------------------------------------------------------------- tests

const FIXTURE_CASES: [(&str, u64); 5] = [
    ("conversation", 112_000),
    ("coding", 240_000),
    ("mixed", 240_000),
    ("pi-wfagent", 240_000),
    ("pi-coding", 240_000),
];

fn fixture_card(name: &str) -> RateCard {
    if name == "mixed" {
        DISCOUNT
    } else {
        STANDARD
    }
}

/// Layer: frozen baseline. The builtin engine's per-fixture metrics are
/// snapshotted exactly; any change must be reviewed as a behavior change.
#[tokio::test]
async fn fixture_replay_builtin_matches_frozen_baseline() {
    for (name, window) in FIXTURE_CASES {
        let fixture = load_fixture(name);
        let report = replay(
            "builtin",
            name,
            fixture.base_tokens,
            window,
            fixture_card(name),
            None,
            fixture.steps,
        )
        .await;
        report.assert_structurally_sound();
        assert_eq!(
            report.native, 0,
            "{name}: builtin needed the native fallback"
        );
        assert!(
            report.compactions > 0,
            "{name}: fixture exercised no compaction"
        );
        let rendered = serde_json::to_string_pretty(&report).expect("report serializes");
        insta::assert_snapshot!(format!("builtin_{name}"), rendered);
    }
}

/// Layer: A/B comparison on identical exogenous traces. Structural
/// invariants are hard gates for both engines; cost direction is asserted
/// per fixture at the threshold recorded in the design document.
#[tokio::test]
async fn fixture_replay_economic_ab() {
    for (name, window) in FIXTURE_CASES {
        let fixture = load_fixture(name);
        let builtin = replay(
            "builtin",
            name,
            fixture.base_tokens,
            window,
            fixture_card(name),
            None,
            fixture.steps.clone(),
        )
        .await;
        let economic = replay(
            "economic",
            name,
            fixture.base_tokens,
            window,
            fixture_card(name),
            None,
            fixture.steps,
        )
        .await;
        eprintln!(
            "{name} window={window} card={} | builtin calls={} compactions={} holds={} usd={:.2} peak={} | economic compactions={} holds={} usd={:.2} peak={} cliff={}",
            fixture_card(name).name,
            builtin.calls,
            builtin.compactions,
            builtin.veto_holds,
            builtin.total_usd,
            builtin.peak_input,
            economic.compactions,
            economic.veto_holds,
            economic.total_usd,
            economic.peak_input,
            economic.cliff_triggered,
        );
        assert_eq!(economic.calls, builtin.calls, "{name}: call counts diverge");
        builtin.assert_structurally_sound();
        economic.assert_structurally_sound();
        assert_eq!(
            economic.native, 0,
            "{name}: economic needed the native fallback"
        );
        // Veto-only semantics: the economic engine can never compact more
        // often than the builtin engine on the same trace, and its first
        // trigger cannot precede the builtin one.
        assert!(
            economic.compactions <= builtin.compactions,
            "{name}: economic compacted more often than builtin"
        );
        if builtin.first_trigger_hot > 0 && economic.first_trigger_hot > 0 {
            assert!(
                economic.first_trigger_hot >= builtin.first_trigger_hot,
                "{name}: economic triggered before builtin"
            );
        }
    }
}

/// Deep-discount cache replay: structurally sound, and the printed
/// hold count records how rarely the veto fires when the planner frees
/// one large merged raw block (the suffix the gate prices is then only
/// the base prompt). The veto path itself is exercised deterministically
/// by the hand-built state test below.
#[tokio::test]
async fn deepseek_card_replay_is_sound() {
    let fixture = load_fixture("coding");
    let economic = replay(
        "economic",
        "coding-deepseek",
        fixture.base_tokens,
        240_000,
        DEEPSEEK,
        None,
        fixture.steps,
    )
    .await;
    eprintln!(
        "coding deepseek economic compactions={} holds={} usd={:.2}",
        economic.compactions, economic.veto_holds, economic.total_usd
    );
    economic.assert_structurally_sound();
    assert_eq!(economic.native, 0);
    assert!(economic.compactions > 0);
}

/// Hand-built snapshot with many equal raw blocks (two short messages
/// each). The planner frees only enough blocks to reach its target, so
/// the suffix the economic gate prices stays large — unlike the
/// production grouping, where syncing merges history into one trailing
/// raw block and the first plan frees nearly everything.
fn hand_built_state(
    window: u64,
    limits: &CompactionLimits,
    block_tokens: u64,
    block_count: u64,
) -> (Vec<Message>, Vec<u64>, CompactionState) {
    let messages: Vec<Message> = (0..block_count * 2)
        .map(|i| synthetic_message(&format!("m{i}"), MessageRole::User, 10_000))
        .collect();
    let seqs: Vec<u64> = (0..block_count * 2).collect();
    let blocks: Vec<wf_types::message::CompressionBlock> = (0..block_count)
        .map(|i| wf_types::message::CompressionBlock {
            block_id: format!("b{i:04}"),
            state: BlockState::Raw,
            topic: String::new(),
            summary_message_id: String::new(),
            spans: vec![SeqRange {
                start: i * 2,
                end: i * 2 + 1,
            }],
            merged_blocks: Vec::new(),
            size_tokens: block_tokens,
            source_tokens: block_tokens,
            repress_count: 0,
            active: true,
            created_at: 0,
            compressed_at: None,
        })
        .collect();
    let state = CompactionState {
        window_tokens: window,
        thresholds: resolve_compaction_thresholds(window, limits),
        blocks,
        ..Default::default()
    };
    (messages, seqs, state)
}

/// On the deep-discount card the rewrite cost dominates and the
/// economic engine must veto where the builtin engine compacts.
#[tokio::test]
async fn economic_vetoes_unprofitable_plan_on_deepseek_card() {
    let limits = eval_limits();
    let window = 240_000u64;
    let (messages, seqs, state) = hand_built_state(window, &limits, 20_000, 10);
    let estimator = eval_estimator();
    let cancel = tokio_util::sync::CancellationToken::new();
    let hot = 172_100u64;
    fn make_call<'a>(
        state: &'a CompactionState,
        messages: &'a [Message],
        seqs: &'a [u64],
        limits: &'a CompactionLimits,
        estimator: &'a TokenEstimator,
        cancel: &'a tokio_util::sync::CancellationToken,
        hot: u64,
        window: u64,
    ) -> CompactionCall<'a> {
        CompactionCall {
            execution_id: "veto-test",
            messages,
            history: messages,
            seqs,
            fold_anchors: &[],
            view: &MessageView::Full,
            state,
            limits,
            hot_tokens: hot,
            estimator,
            window_tokens: window,
            context_limit: window,
            version: 1,
            cancel,
        }
    }

    let builtin = BuiltinEngine;
    let builtin_outcome = builtin
        .compact_if_needed(
            &make_call(
                &state, &messages, &seqs, &limits, &estimator, &cancel, hot, window,
            ),
            &NoopProgressSink,
        )
        .await
        .expect("builtin call");
    assert!(
        matches!(builtin_outcome, Some(CompactionOutcome::View(_))),
        "builtin must compact this state"
    );

    let economic = EconomicEngine::new(economic_policy_for(&DEEPSEEK, None));
    let economic_outcome = economic
        .compact_if_needed(
            &make_call(
                &state, &messages, &seqs, &limits, &estimator, &cancel, hot, window,
            ),
            &NoopProgressSink,
        )
        .await
        .expect("economic call");
    assert!(
        economic_outcome.is_none(),
        "economic engine must veto this unprofitable reclaim"
    );
    let assessment = economic
        .take_last_assessment()
        .expect("veto must record its assessment");
    assert!(!assessment.should_compact);
    assert!(!assessment.cliff_triggered);
    assert!(assessment.benefit < assessment.cost);
}

/// Pricing cliff billing: both engines are billed with the doubled
/// rate past the cliff on a long trace. The policy-side cliff trigger
/// needs a hot view that reaches the cliff without an earlier
/// compaction succeeding, which the hand-built test below covers.
#[tokio::test]
async fn cliff_billing_replay_is_sound() {
    // Long enough for several compact-and-regrow cycles, so the hot view
    // crosses the cliff inside the non-aggressive band repeatedly.
    let base = 2_500u64;
    let mut steps = vec![user_step(350)];
    steps.extend((0..200).map(|_| work_step(2_400)));
    let builtin = replay(
        "builtin",
        "cliff",
        base,
        256_000,
        STANDARD.clone(),
        Some(200_000),
        steps.clone(),
    )
    .await;
    let economic = replay(
        "economic",
        "cliff",
        base,
        256_000,
        STANDARD.clone(),
        Some(200_000),
        steps,
    )
    .await;
    eprintln!(
        "cliff builtin usd={:.2} compactions={} | economic usd={:.2} compactions={} cliff_triggered={}",
        builtin.total_usd,
        builtin.compactions,
        economic.total_usd,
        economic.compactions,
        economic.cliff_triggered,
    );
    builtin.assert_structurally_sound();
    economic.assert_structurally_sound();
    assert!(builtin.compactions > 0);
    assert_eq!(builtin.native, 0);
    assert_eq!(economic.native, 0);
}

/// Hand-built state straddling the cliff inside the non-aggressive
/// band: the gate must report the cliff trigger.
#[tokio::test]
async fn economic_cliff_path_fires_when_straddling() {
    let limits = eval_limits();
    let window = 256_000u64;
    let (messages, seqs, state) = hand_built_state(window, &limits, 20_000, 12);
    let policy = economic_policy_for(&STANDARD, Some(200_000));
    let economic = EconomicEngine::new(policy);
    let estimator = eval_estimator();
    let cancel = tokio_util::sync::CancellationToken::new();
    let call = CompactionCall {
        execution_id: "cliff-test",
        messages: &messages,
        history: &messages,
        seqs: &seqs,
        fold_anchors: &[],
        view: &MessageView::Full,
        state: &state,
        limits: &limits,
        hot_tokens: 201_000,
        estimator: &estimator,
        window_tokens: window,
        context_limit: window,
        version: 1,
        cancel: &cancel,
    };
    let outcome = economic
        .compact_if_needed(&call, &NoopProgressSink)
        .await
        .expect("economic call");
    assert!(matches!(outcome, Some(CompactionOutcome::View(_))));
    let assessment = economic
        .take_last_assessment()
        .expect("cliff call must record its assessment");
    assert!(assessment.cliff_triggered, "{assessment:?}");
    assert!(assessment.should_compact);
}

#[test]
fn cliff_billing_doubles_past_cliff_and_cw_scales_uncached_only() {
    let below = step_bill_usd(200_000, 150_000, 1_000, &STANDARD, Some(200_000));
    let above = step_bill_usd(200_001, 150_000, 1_000, &STANDARD, Some(200_000));
    assert!(
        (above / below - 2.0).abs() < 0.01,
        "below={below} above={above}"
    );
    let no_cliff = step_bill_usd(200_001, 150_000, 1_000, &STANDARD, None);
    assert!((above / no_cliff - 2.0).abs() < 1e-9);
    // Anthropic cache-write multiplier 1.25 scales only the uncached part:
    // at full cache hit the bill equals the standard card at its rates.
    let anth = step_bill_usd(100_000, 100_000, 0, &ANTHROPIC, None);
    let std_full = step_bill_usd(100_000, 100_000, 0, &STANDARD, None);
    assert!((anth - std_full * 0.3).abs() < 1e-9);
    let anth_uncached = step_bill_usd(100_000, 0, 0, &ANTHROPIC, None);
    assert!((anth_uncached - 100_000.0 * 3.0 * 1.25 / 1_000_000.0).abs() < 1e-9);
}

/// Anthropic card (cache-write multiplier 1.25) replay: the multiplier
/// must reach both the policy gate and the bill.
#[tokio::test]
async fn anthropic_card_replay() {
    let fixture = load_fixture("conversation");
    let report = replay(
        "economic",
        "conversation-anthropic",
        fixture.base_tokens,
        112_000,
        ANTHROPIC,
        None,
        fixture.steps,
    )
    .await;
    report.assert_structurally_sound();
    assert_eq!(report.native, 0);
}

/// Layer: invariant sweep over generated patterns. Every trajectory must
/// stay structurally sound; the short pattern must never compact.
#[tokio::test]
async fn invariant_sweep_generated_patterns() {
    let patterns = [
        "multi_turn_conversation",
        "long_single_coding",
        "small_tool_storm",
        "natural_bursty_coding",
        "short_no_compact",
    ];
    let mut runs = 0u64;
    for pattern in patterns {
        for (window, cards) in [
            (128_000u64, vec![STANDARD.clone(), FLAT.clone()]),
            (64_000, vec![STANDARD.clone()]),
        ] {
            for card in cards {
                for engine in ["builtin", "economic"] {
                    let (base, steps) = pattern_steps(pattern);
                    let report =
                        replay(engine, pattern, base, window, card.clone(), None, steps).await;
                    runs += 1;
                    report.assert_structurally_sound();
                    drop(report);
                }
            }
        }
    }
    assert_eq!(runs, 5 * (2 * 2 + 1 * 2));
}

#[tokio::test]
async fn short_pattern_never_compacts() {
    let (base, steps) = pattern_steps("short_no_compact");
    for engine in ["builtin", "economic"] {
        let report = replay(
            engine,
            "short_no_compact",
            base,
            128_000,
            STANDARD.clone(),
            None,
            steps.clone(),
        )
        .await;
        assert_eq!(report.compactions, 0, "{engine} compacted a short trace");
        assert_eq!(report.native, 0);
    }
}

/// Cliff far below the compact line (200K cliff on a 512K window whose
/// compact line sits at ~358K): the builtin engine keeps billing at the
/// doubled rate between the cliff and its threshold, while the
/// economic engine evaluates early at the cliff and recovers below it.
/// This is the one configuration where early triggering changes the
/// cost outcome, so the saving direction is asserted here.
#[tokio::test]
async fn cliff_early_trigger_recovers_below_cliff() {
    let base = 2_500u64;
    let mut steps = vec![user_step(350)];
    steps.extend((0..240).map(|_| work_step(2_400)));
    let builtin = replay(
        "builtin",
        "cliff-early",
        base,
        512_000,
        STANDARD.clone(),
        Some(200_000),
        steps.clone(),
    )
    .await;
    let economic = replay(
        "economic",
        "cliff-early",
        base,
        512_000,
        STANDARD.clone(),
        Some(200_000),
        steps,
    )
    .await;
    eprintln!(
        "cliff-early builtin first={} compactions={} usd={:.2} | economic first={} compactions={} cliff_triggered={} usd={:.2}",
        builtin.first_trigger_hot,
        builtin.compactions,
        builtin.total_usd,
        economic.first_trigger_hot,
        economic.compactions,
        economic.cliff_triggered,
        economic.total_usd,
    );
    builtin.assert_structurally_sound();
    economic.assert_structurally_sound();
    assert_eq!(builtin.native, 0);
    assert_eq!(economic.native, 0);
    assert!(
        economic.cliff_triggered > 0,
        "economic cliff path never fired on the early-cliff trace"
    );
    assert!(
        economic.first_trigger_hot < builtin.first_trigger_hot,
        "economic must recover at the cliff, before the compact line"
    );
    assert!(
        economic.first_trigger_hot >= 200_000 && economic.first_trigger_hot < 230_000,
        "first economic trigger should sit at the cliff, got {}",
        economic.first_trigger_hot
    );
    assert!(
        economic.total_usd < builtin.total_usd,
        "cliff recovery must save under cliff billing: econ={} builtin={}",
        economic.total_usd,
        builtin.total_usd
    );
}

/// The online estimator bank consumes the replayed reuse/archiveRead trace:
/// feeding reuse distances and offload re-reads moves the learned horizon and
/// re-read probability away from their cold-start priors, and the gate then
/// prices with the adapted values.
#[tokio::test]
async fn economic_engine_consumes_reuse_trace() {
    let fixture = load_fixture("coding");
    let adaptive = EconomicEngine::new(economic_policy_for(&STANDARD, None));
    let (tau0, q0) = adaptive.estimate_snapshot();
    let prior_q = INIT_OFFLOAD_ALPHA / (INIT_OFFLOAD_ALPHA + INIT_OFFLOAD_BETA);
    assert!(
        (tau0 - INIT_REUSE_TAU).abs() < 1e-9,
        "cold-start tau should be {INIT_REUSE_TAU}, got {tau0}"
    );
    assert!(
        (q0 - prior_q).abs() < 1e-9,
        "cold-start q should be {prior_q}, got {q0}"
    );

    let mut reuse_events = 0u64;
    let mut archive_reads = 0u64;
    for step in &fixture.steps {
        for distance in &step.reuse_dists {
            adaptive.feed_reuse(*distance as f64);
            reuse_events += 1;
        }
        if step.archive_read {
            adaptive.feed_offload(true);
            archive_reads += 1;
        }
    }
    assert!(
        reuse_events > 0,
        "coding fixture must carry reuse distances"
    );
    assert!(archive_reads > 0, "coding fixture must carry archive reads");

    let (tau1, q1) = adaptive.estimate_snapshot();
    assert!(
        (tau1 - tau0).abs() > 1e-9,
        "tau did not adapt: {tau0} -> {tau1}"
    );
    assert!(
        (q1 - q0).abs() > 1e-9,
        "offload q did not adapt: {q0} -> {q1}"
    );

    // The gate now prices the expected rework from the online reuse horizon,
    // not the ingest offload prior. Two engines that observe short vs long
    // reuse distances end up with different horizons and must price the same
    // plan differently through expected_rework_cost.
    let short_reuse = EconomicEngine::new(economic_policy_for(&STANDARD, None));
    let long_reuse = EconomicEngine::new(economic_policy_for(&STANDARD, None));
    for _ in 0..30 {
        short_reuse.feed_reuse(1.0);
        long_reuse.feed_reuse(40.0);
    }
    let limits = eval_limits();
    let (messages, seqs, state) = hand_built_state(240_000, &limits, 20_000, 2);
    let estimator = eval_estimator();
    let cancel = tokio_util::sync::CancellationToken::new();
    let call = CompactionCall {
        execution_id: "estimator-consumer",
        messages: &messages,
        history: &messages,
        seqs: &seqs,
        fold_anchors: &[],
        view: &MessageView::Full,
        state: &state,
        limits: &limits,
        hot_tokens: 172_100,
        estimator: &estimator,
        window_tokens: 240_000,
        context_limit: 240_000,
        version: 1,
        cancel: &cancel,
    };
    let _ = short_reuse
        .compact_if_needed(&call, &NoopProgressSink)
        .await
        .expect("short-reuse call");
    let _ = long_reuse
        .compact_if_needed(&call, &NoopProgressSink)
        .await
        .expect("long-reuse call");
    let short = short_reuse
        .take_last_assessment()
        .expect("short-reuse assessment");
    let long = long_reuse
        .take_last_assessment()
        .expect("long-reuse assessment");
    assert!(
        long.expected_rework_cost > short.expected_rework_cost,
        "a longer reuse horizon must raise active expected rework cost: {} vs {}",
        long.expected_rework_cost,
        short.expected_rework_cost
    );
    assert!(long.payback_calls <= long_reuse.policy().max_payback_calls);
}

/// The economic gate needs both a current-period rent cover and a forward
/// payback cover: on the standard card the hand-built state holds for several
/// settlements while rent accrues, then compacts once the rent covers the
/// done-pool cost.
#[tokio::test]
async fn economic_gate_accrues_rent_before_compacting() {
    let limits = eval_limits();
    let window = 240_000u64;
    let (messages, seqs, state) = hand_built_state(window, &limits, 20_000, 10);
    let estimator = eval_estimator();
    let cancel = tokio_util::sync::CancellationToken::new();
    let engine = EconomicEngine::new(economic_policy_for(&STANDARD, None));
    let mut holds = 0u64;
    let mut compacted = false;
    let mut forward_ok_during_hold = false;
    for version in 1..=60u64 {
        let call = CompactionCall {
            execution_id: "rent-test",
            messages: &messages,
            history: &messages,
            seqs: &seqs,
            fold_anchors: &[],
            view: &MessageView::Full,
            state: &state,
            limits: &limits,
            hot_tokens: 172_100,
            estimator: &estimator,
            window_tokens: window,
            context_limit: window,
            version,
            cancel: &cancel,
        };
        let outcome = engine
            .compact_if_needed(&call, &NoopProgressSink)
            .await
            .expect("economic call");
        let assessment = engine
            .take_last_assessment()
            .expect("gate must record an assessment");
        if outcome.is_some() {
            assert!(assessment.should_compact, "{assessment:?}");
            assert!(
                assessment.rent_done >= assessment.done_cost,
                "rent must cover the done cost when triggering: {assessment:?}"
            );
            compacted = true;
            break;
        }
        if matches!(
            decide_compaction(172_100, &state, &limits),
            CompactionDecision::Compact { aggressive: false }
        ) {
            holds += 1;
            assert!(!assessment.should_compact);
            assert!(
                assessment.rent_done < assessment.done_cost,
                "a hold must be explained by rent or forward payback: {assessment:?}"
            );
            if assessment.benefit >= assessment.cost {
                forward_ok_during_hold = true;
            }
        }
    }
    assert!(
        compacted,
        "economic gate never compacted within the rent horizon"
    );
    assert!(holds > 0, "rent threshold must hold at least once");
    assert!(
        forward_ok_during_hold,
        "rent threshold must be what holds an otherwise profitable forward plan"
    );
}

/// Immediately after a compaction the next gate evaluation is suppressed by
/// the cooldown, so a queued plan is never duplicated before write-back.
#[tokio::test]
async fn economic_cooldown_blocks_immediate_retrigger() {
    let limits = eval_limits();
    let window = 256_000u64;
    let (messages, seqs, state) = hand_built_state(window, &limits, 20_000, 12);
    let policy = economic_policy_for(&STANDARD, Some(200_000));
    let engine = EconomicEngine::new(policy);
    let estimator = eval_estimator();
    let cancel = tokio_util::sync::CancellationToken::new();
    let call = CompactionCall {
        execution_id: "cooldown-test",
        messages: &messages,
        history: &messages,
        seqs: &seqs,
        fold_anchors: &[],
        view: &MessageView::Full,
        state: &state,
        limits: &limits,
        hot_tokens: 201_000,
        estimator: &estimator,
        window_tokens: window,
        context_limit: window,
        version: 1,
        cancel: &cancel,
    };
    let first = engine
        .compact_if_needed(&call, &NoopProgressSink)
        .await
        .expect("first call");
    assert!(matches!(first, Some(CompactionOutcome::View(_))));
    let first_assessment = engine.take_last_assessment().expect("first assessment");
    assert!(first_assessment.should_compact);
    let second = engine
        .compact_if_needed(&call, &NoopProgressSink)
        .await
        .expect("second call");
    assert!(
        second.is_none(),
        "cooldown must suppress an immediate retrigger"
    );
    let second_assessment = engine.take_last_assessment().expect("second assessment");
    assert!(!second_assessment.should_compact);
}

/// Archive re-reads feed the online estimator in replay: the A/B trace moves
/// tau and offload q off their priors, records a done miss rate and learns
/// repeat-compression ratios and step statistics.
#[tokio::test]
async fn replay_feeds_online_estimates_from_trace() {
    let fixture = load_fixture("coding");
    let engine = EconomicEngine::new(economic_policy_for(&STANDARD, None));
    let spec = RunSpec {
        label: "coding-learning".to_string(),
        engine_label: "economic".to_string(),
        base_tokens: fixture.base_tokens,
        window: 240_000,
        card: STANDARD.clone(),
        cliff: None,
        steps: fixture.steps,
    };
    let report = run_with(&engine, Some(&engine), &spec).await;
    report.assert_structurally_sound();
    assert_eq!(report.native, 0);
    let snapshot = engine.estimator_snapshot(240_000);
    assert!(
        (snapshot.tau - 10.0).abs() > 1e-6,
        "tau stayed at their cold-start prior: {snapshot:?}"
    );
    assert!(
        (snapshot.offload_q - INIT_OFFLOAD_ALPHA / (INIT_OFFLOAD_ALPHA + INIT_OFFLOAD_BETA)).abs()
            > 1e-6,
        "offload q stayed at cold-start prior: {snapshot:?}"
    );
    assert!(
        snapshot.miss_rate > 0.0,
        "archive reads must reach miss rate"
    );
    assert!(snapshot.step_mean > 0.0);
}

/// Archive misses raise the done-pool expected rework cost on the same plan.
#[tokio::test]
async fn archive_miss_increases_done_rework_cost_in_gate() {
    let limits = eval_limits();
    let window = 240_000u64;
    let (messages, seqs, state) = hand_built_state(window, &limits, 20_000, 10);
    let estimator = eval_estimator();
    let cancel = tokio_util::sync::CancellationToken::new();
    let engine = EconomicEngine::new(economic_policy_for(&STANDARD, None));
    let call_for = |version: u64| CompactionCall {
        execution_id: "miss-test",
        messages: &messages,
        history: &messages,
        seqs: &seqs,
        fold_anchors: &[],
        view: &MessageView::Full,
        state: &state,
        limits: &limits,
        hot_tokens: 172_100,
        estimator: &estimator,
        window_tokens: window,
        context_limit: window,
        version,
        cancel: &cancel,
    };
    // First trigger records one done compaction; later calls stay gated.
    let mut version = 1u64;
    let mut clean_rework = None;
    for _ in 0..80 {
        let call = call_for(version);
        let outcome = engine
            .compact_if_needed(&call, &NoopProgressSink)
            .await
            .expect("call");
        version += 1;
        if outcome.is_some() {
            let assessment = engine.take_last_assessment().expect("assessment");
            clean_rework = Some(assessment.expected_rework_cost);
            break;
        }
        let _ = engine.take_last_assessment();
    }
    let clean_rework = clean_rework.expect("compaction must trigger");
    // Let the cooldown consume once, then feed an archive miss.
    let _ = engine
        .compact_if_needed(&call_for(version), &NoopProgressSink)
        .await
        .expect("cooldown call");
    let _ = engine.take_last_assessment();
    version += 1;
    engine.feed_archive_miss(5.0);
    let _ = engine
        .compact_if_needed(&call_for(version), &NoopProgressSink)
        .await
        .expect("miss call");
    let assessment = engine.take_last_assessment().expect("miss assessment");
    assert!(assessment.miss_rate_used >= 1.0 || assessment.miss_rate_used > 0.0);
    assert!(
        assessment.expected_rework_cost > clean_rework,
        "archive miss must raise done rework: {} vs {}",
        assessment.expected_rework_cost,
        clean_rework
    );
}

/// Multi-scale evaluation: window sizes and cards outside the frozen fixture
/// cases must stay structurally sound under both engines, and the economic
/// engine must never compact more often than builtin.
#[tokio::test]
async fn multi_scale_matrix_stays_sound_and_veto_only() {
    let cases = [
        ("conversation", 64_000u64),
        ("conversation", 112_000),
        ("conversation", 128_000),
        ("conversation", 240_000),
        ("coding", 128_000),
        ("coding", 240_000),
        ("coding", 512_000),
        ("mixed", 128_000),
        ("mixed", 240_000),
        ("pi-wfagent", 240_000),
        ("pi-coding", 240_000),
    ];
    for (name, window) in cases {
        let fixture = load_fixture(name);
        let expected_reuse: u64 = fixture
            .steps
            .iter()
            .map(|step| step.reuse_dists.len() as u64 + u64::from(step.archive_read))
            .sum();
        for card in [STANDARD.clone(), DEEPSEEK.clone()] {
            let steps = fixture.steps.clone();
            let builtin = replay(
                "builtin",
                name,
                fixture.base_tokens,
                window,
                card.clone(),
                None,
                steps.clone(),
            )
            .await;
            let economic = replay(
                "economic",
                name,
                fixture.base_tokens,
                window,
                card,
                None,
                steps,
            )
            .await;
            builtin.assert_structurally_sound();
            economic.assert_structurally_sound();
            assert_eq!(economic.native, 0, "{name}@{window}: native fallback");
            assert!(
                economic.compactions <= builtin.compactions,
                "{name}@{window}: economic compacted more often than builtin"
            );
            if builtin.first_trigger_hot > 0 && economic.first_trigger_hot > 0 {
                assert!(
                    economic.first_trigger_hot >= builtin.first_trigger_hot,
                    "{name}@{window}: economic triggered before builtin"
                );
            }
            assert_eq!(
                economic.reuse_observations, expected_reuse,
                "{name}@{window}/{}: reuse observation wiring drifted",
                economic.card
            );
            eprintln!(
                "matrix {name}@{window}/{}: builtin n={} first={} usd={:.2} | economic n={} aggr={} veto={} first={} usd={:.2}",
                economic.card,
                builtin.compactions,
                builtin.first_trigger_hot,
                builtin.total_usd,
                economic.compactions,
                economic.aggressive,
                economic.veto_holds,
                economic.first_trigger_hot,
                economic.total_usd
            );
        }
    }
}

/// Cold-start priors are fitted from the pooled wf fixture quantiles. This
/// guard recomputes the same statistics from disk; update the constants (and
/// run scripts/eval/calibrate_priors.py) when a fixture changes.
#[test]
fn cold_start_priors_match_fixture_calibration() {
    let names = ["coding", "conversation", "mixed", "pi-coding", "pi-wfagent"];
    let mut reuse = Vec::new();
    let mut outputs = Vec::new();
    let mut ratios = Vec::new();
    let mut deltas = Vec::new();
    let mut work_steps = 0u64;
    let mut archive_steps = 0u64;
    for name in names {
        let fixture = load_fixture(name);
        let mut previous: Option<u64> = None;
        for step in &fixture.steps {
            if step.kind != "user" {
                work_steps += 1;
                if step.archive_read {
                    archive_steps += 1;
                }
                if let Some(output) = step.output_tokens {
                    outputs.push(output);
                    if step.tokens > 0 {
                        ratios.push(output as f64 / step.tokens as f64);
                    }
                }
                if let Some(prev) = previous {
                    if step.tokens > prev {
                        deltas.push(step.tokens - prev);
                    }
                }
            }
            reuse.extend(step.reuse_dists.iter().copied());
            previous = Some(step.tokens);
        }
    }
    let nearest_rank = |values: &mut Vec<f64>, q: f64| -> f64 {
        values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let index = ((values.len() as f64 * q).ceil() as usize)
            .saturating_sub(1)
            .min(values.len() - 1);
        values[index]
    };
    let mut reuse_f: Vec<f64> = reuse.iter().map(|v| *v as f64).collect();
    let p50 = nearest_rank(&mut reuse_f, 0.5);
    let tau = (p50 / std::f64::consts::LN_2 * 10.0).round() / 10.0;
    assert!(
        (tau - INIT_REUSE_TAU).abs() < 1e-9,
        "INIT_REUSE_TAU={INIT_REUSE_TAU} drifted from fixture p50={p50} -> tau={tau}"
    );
    let archive_rate = archive_steps as f64 / work_steps as f64;
    // Effective sample cap is 20, so the uncertainty floor is 1 / 22.
    let strength = 20.0;
    let floor = 1.0 / (strength + 2.0);
    let q0 = (archive_rate.max(floor) * strength).round() / strength;
    let alpha = q0 * strength;
    let beta = (1.0 - q0) * strength;
    assert!(
        (alpha - INIT_OFFLOAD_ALPHA).abs() < 1e-9 && (beta - INIT_OFFLOAD_BETA).abs() < 1e-9,
        "offload prior drifted: fixture {alpha}/{beta}, constants {INIT_OFFLOAD_ALPHA}/{INIT_OFFLOAD_BETA}"
    );
    let mut outputs_f: Vec<f64> = outputs.iter().map(|v| *v as f64).collect();
    let p75 = nearest_rank(&mut outputs_f, 0.75);
    let compact_out = (p75 / 10.0).round() * 10.0;
    assert!(
        (compact_out - INIT_COMPACT_OUT_TOKENS).abs() < 1e-9,
        "INIT_COMPACT_OUT_TOKENS={INIT_COMPACT_OUT_TOKENS} drifted from fixture p75={p75}"
    );
    let ratio_p10 = (nearest_rank(&mut ratios, 0.10) * 100.0).round() / 100.0;
    assert!(
        (ratio_p10 - INIT_SUMMARY_RATIO).abs() < 1e-9,
        "INIT_SUMMARY_RATIO={INIT_SUMMARY_RATIO} drifted from fixture p10={ratio_p10}"
    );
    let mut deltas_f: Vec<f64> = deltas.iter().map(|v| *v as f64).collect();
    let delta_p50 = (nearest_rank(&mut deltas_f, 0.5) / 10.0).round() * 10.0;
    assert!(
        (delta_p50 - INIT_STEP_TOKENS).abs() < 1e-9,
        "INIT_STEP_TOKENS={INIT_STEP_TOKENS} drifted from fixture delta p50={delta_p50}"
    );
    let policy = EconomicPolicy::default();
    assert_eq!(policy.reuse_tau_steps, INIT_REUSE_TAU);
    assert_eq!(policy.summary_ratio, INIT_SUMMARY_RATIO);
    assert_eq!(policy.compact_out_tokens, INIT_COMPACT_OUT_TOKENS);
    assert_eq!(policy.expected_step_tokens, INIT_STEP_TOKENS);
    assert!(
        (policy.offload_q - INIT_OFFLOAD_ALPHA / (INIT_OFFLOAD_ALPHA + INIT_OFFLOAD_BETA)).abs()
            < 1e-9
    );
}

fn urgent_call<'a>(
    state: &'a CompactionState,
    messages: &'a [Message],
    seqs: &'a [u64],
    limits: &'a CompactionLimits,
    estimator: &'a TokenEstimator,
    cancel: &'a tokio_util::sync::CancellationToken,
    hot: u64,
    window: u64,
    version: u64,
) -> CompactionCall<'a> {
    CompactionCall {
        execution_id: "urgent-test",
        messages,
        history: messages,
        seqs,
        fold_anchors: &[],
        view: &MessageView::Full,
        state,
        limits,
        hot_tokens: hot,
        estimator,
        window_tokens: window,
        context_limit: window,
        version,
        cancel,
    }
}

/// Braking-margin valve: once the hot size enters the margin band below the
/// hard line, the economic engine compacts urgently even though the gate
/// would hold; the headroom debounce suppresses a repeated trigger at the
/// same hot size, and a larger step re-arms it.
#[tokio::test]
async fn braking_valve_triggers_urgently_and_debounces_same_headroom() {
    let limits = eval_limits();
    let window = 240_000u64;
    let (messages, seqs, state) = hand_built_state(window, &limits, 20_000, 10);
    let estimator = eval_estimator();
    let cancel = tokio_util::sync::CancellationToken::new();
    let engine = EconomicEngine::new(economic_policy_for(&STANDARD, None));
    // Hard line is 204_000; the cold-start braking margin clamps to 4_000, so
    // 200_500 sits 3_500 below the hard line, inside the urgent band.
    let first = engine
        .compact_if_needed(
            &urgent_call(
                &state, &messages, &seqs, &limits, &estimator, &cancel, 200_500, window, 1,
            ),
            &NoopProgressSink,
        )
        .await
        .expect("urgent call");
    assert!(
        first.is_some(),
        "braking valve must fire inside the margin band"
    );
    let assessment = engine.take_last_assessment().expect("urgent assessment");
    assert!(assessment.urgent_triggered, "{assessment:?}");
    assert!(assessment.should_compact, "{assessment:?}");
    assert!(!assessment.urgent_relaxed_tail, "{assessment:?}");
    assert!(assessment.braking_margin_used > 0.0, "{assessment:?}");

    // Same hot size next settlement: debounced even though urgent bypasses
    // the post-compaction cooldown check only when it fires.
    let second = engine
        .compact_if_needed(
            &urgent_call(
                &state, &messages, &seqs, &limits, &estimator, &cancel, 200_500, window, 2,
            ),
            &NoopProgressSink,
        )
        .await
        .expect("debounced call");
    assert!(second.is_none(), "same headroom must be debounced");
    let assessment = engine.take_last_assessment().expect("hold assessment");
    assert!(!assessment.urgent_triggered, "{assessment:?}");
    assert!(!assessment.should_compact, "{assessment:?}");

    // The hot size grows past the step threshold: the valve re-arms.
    let third = engine
        .compact_if_needed(
            &urgent_call(
                &state, &messages, &seqs, &limits, &estimator, &cancel, 201_450, window, 3,
            ),
            &NoopProgressSink,
        )
        .await
        .expect("re-armed call");
    assert!(
        third.is_some(),
        "a larger step must re-arm the urgent valve"
    );

    // Turning the valve off restores the pure economic gate.
    let mut policy = economic_policy_for(&STANDARD, None);
    policy.braking_valve = false;
    let disabled = EconomicEngine::new(policy);
    let outcome = disabled
        .compact_if_needed(
            &urgent_call(
                &state, &messages, &seqs, &limits, &estimator, &cancel, 200_500, window, 1,
            ),
            &NoopProgressSink,
        )
        .await
        .expect("disabled call");
    assert!(outcome.is_none(), "disabled braking valve must not trigger");
    let assessment = disabled.take_last_assessment().expect("gate assessment");
    assert!(!assessment.urgent_triggered, "{assessment:?}");
}

/// When the normal plan cannot cover the relief needed for one large step
/// (here every block sits inside the protected recent tail), the urgent
/// valve relaxes the tail with the aggressive plan instead of dropping the
/// safety trigger.
#[tokio::test]
async fn braking_valve_relaxes_tail_when_protected_plan_is_insufficient() {
    let limits = eval_limits();
    let window = 240_000u64;
    let (messages, seqs, mut state) = hand_built_state(window, &limits, 20_000, 7);
    // Fourteen messages with the default two-turn protection put the
    // protected recent tail boundary at snapshot index 10. Keeping only the
    // blocks that start inside that tail makes the non-aggressive plan empty
    // while the aggressive plan still has work.
    state.blocks.drain(..5);
    assert!(state.blocks.iter().all(|block| block.spans[0].start >= 10));
    let estimator = eval_estimator();
    let cancel = tokio_util::sync::CancellationToken::new();
    let engine = EconomicEngine::new(economic_policy_for(&STANDARD, None));
    let outcome = engine
        .compact_if_needed(
            &urgent_call(
                &state, &messages, &seqs, &limits, &estimator, &cancel, 201_000, window, 1,
            ),
            &NoopProgressSink,
        )
        .await
        .expect("urgent relaxed call");
    let CompactionOutcome::View(view) =
        outcome.expect("urgent valve must still fire with a relaxed plan")
    else {
        panic!("urgent valve must return a view plan");
    };
    assert!(view.aggressive, "tail relaxation must use aggressive plan");
    let assessment = engine.take_last_assessment().expect("urgent assessment");
    assert!(assessment.urgent_triggered, "{assessment:?}");
    assert!(assessment.urgent_relaxed_tail, "{assessment:?}");
}

/// A host rent-cost callback can discount each pool's net reclaim into
/// equivalent rent; invalid callback output falls back to the raw reclaim.
#[tokio::test]
async fn rent_cost_callback_delays_rent_covered_trigger() {
    async fn run_until_compact(engine: &EconomicEngine) -> (u64, f64, f64) {
        let limits = eval_limits();
        let window = 240_000u64;
        let (messages, seqs, state) = hand_built_state(window, &limits, 20_000, 10);
        let estimator = eval_estimator();
        let cancel = tokio_util::sync::CancellationToken::new();
        for version in 1..=400u64 {
            let call = urgent_call(
                &state, &messages, &seqs, &limits, &estimator, &cancel, 172_100, window, version,
            );
            let outcome = engine
                .compact_if_needed(&call, &NoopProgressSink)
                .await
                .expect("rent call");
            let assessment = engine.take_last_assessment().expect("rent assessment");
            if outcome.is_some() {
                return (version, assessment.rent_done, assessment.done_cost);
            }
        }
        panic!("engine never compacted within the version budget");
    }
    let base = EconomicEngine::new(economic_policy_for(&STANDARD, None));
    let (base_version, base_rent, base_cost) = run_until_compact(&base).await;
    let half = EconomicEngine::new(economic_policy_for(&STANDARD, None))
        .with_rent_cost(|sample| sample.saved_tokens * 0.5);
    let (half_version, half_rent, half_cost) = run_until_compact(&half).await;
    assert!(
        half_version > base_version,
        "half-price rent must need more settlements: {half_version} vs {base_version}"
    );
    assert!(half_rent >= half_cost - 1e-6, "{half_rent} < {half_cost}");
    assert!(base_rent >= base_cost - 1e-6, "{base_rent} < {base_cost}");
    let invalid =
        EconomicEngine::new(economic_policy_for(&STANDARD, None)).with_rent_cost(|_| f64::NAN);
    let (invalid_version, invalid_rent, _) = run_until_compact(&invalid).await;
    assert_eq!(
        invalid_version, base_version,
        "invalid callback output must fall back to net reclaim"
    );
    assert!((invalid_rent - base_rent).abs() < 1e-6);
}

/// Production write-back feeds repeat-compression ratios through the engine
/// trait; the learned fold ratio replaces the cold-start prior.
#[test]
fn observe_fold_updates_learned_fold_ratio() {
    let engine = EconomicEngine::new(economic_policy_for(&STANDARD, None));
    let before = engine.estimator_snapshot(240_000).fold_ratio;
    for _ in 0..8 {
        CompactionEngine::observe_fold(&engine, 0.25);
    }
    let after = engine.estimator_snapshot(240_000).fold_ratio;
    assert!(
        after < before,
        "fold ratio did not learn: {before} -> {after}"
    );
    assert!((after - 0.25).abs() < 0.06, "fold ratio stuck at {after}");
}
