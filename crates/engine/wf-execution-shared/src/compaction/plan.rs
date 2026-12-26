use std::collections::{HashMap, HashSet};

use wf_types::config::limits::CompactionLimits;
use wf_types::message::{
    BlockOutcome, BlockState, CompactionPlanItem, CompactionState, CompressionBlock, Message,
    MessageView,
};

use super::budget::{
    k_repress, r_min_range, r_repress, resolve_compaction_thresholds, resolve_summary_call_budget,
    stateless_plan_factor, PLAN_MAX_ITEMS_DEFAULT, RECENT_RAW_TURNS_DEFAULT,
};
use super::strategy::{compaction_strategy_name, is_single_summary_strategy};

/// Sequence coordinate per snapshot position (`None` for undecodable
/// positions). `Full` snapshots align with history; compacted snapshots
/// resolve summaries by id and ranges by interval.
fn snapshot_seq_map(
    view: &MessageView,
    snapshot: &[Message],
    history: &[Message],
    seqs: &[u64],
) -> Vec<Option<u64>> {
    if matches!(view, MessageView::Full) && snapshot.len() == history.len() {
        return seqs.iter().copied().map(Some).collect();
    }
    let id_to_seq: HashMap<&str, u64> = history
        .iter()
        .zip(seqs.iter())
        .map(|(m, s)| (m.id.as_str(), *s))
        .collect();
    match view {
        MessageView::Compacted { segments } => {
            let mut seqs_out = Vec::with_capacity(snapshot.len());
            for segment in segments {
                match segment {
                    wf_types::message::ViewSegment::Summary { message_id } => {
                        seqs_out.push(id_to_seq.get(message_id.as_str()).copied());
                    }
                    wf_types::message::ViewSegment::Range { start_seq, end_seq } => {
                        for seq in seqs.iter() {
                            if *seq >= *start_seq && *seq <= *end_seq {
                                seqs_out.push(Some(*seq));
                            }
                        }
                    }
                }
            }
            seqs_out.truncate(snapshot.len());
            while seqs_out.len() < snapshot.len() {
                seqs_out.push(None);
            }
            seqs_out
        }
        _ => snapshot.iter().map(|_| None).collect(),
    }
}

/// Build a one-shot stateless plan over snapshot costs: chunk into
/// call-budget slices with version-anchored block ids, then widen
/// adjacent slices while the item count exceeds `max_items`. Coverage is
/// never truncated (every index belongs to exactly one item); the widening
/// loop only fires on extreme over-budget arrays. No block table is
/// involved: the pipeline aggregates the item summaries and reports the
/// anchored ids back as outcomes. The version anchor keeps same-version
/// outcomes comparable and stale versions discardable by the anchor check.
pub fn build_stateless_plan(
    costs: &[u64],
    budget: u64,
    max_items: usize,
    array_version: u64,
) -> Vec<CompactionPlanItem> {
    let budget = budget.max(1);
    let cap = max_items.max(1);
    let mut items = Vec::new();
    let mut cursor = 0usize;
    while cursor < costs.len() && items.len() < cap {
        let mut end = cursor;
        let mut acc = 0u64;
        while end < costs.len() {
            if acc > 0 && acc.saturating_add(costs[end]) > budget {
                break;
            }
            acc = acc.saturating_add(costs[end]);
            end = end.saturating_add(1);
        }
        if end == cursor {
            end = end.saturating_add(1);
        }
        items.push(CompactionPlanItem {
            block_id: format!("v{array_version}w{0:04}", items.len()),
            start: cursor,
            end,
            depth: 0,
            extra_block_ids: Vec::new(),
        });
        cursor = end;
    }
    // Uncovered tail (cap hit before the end): append it whole so coverage
    // stays complete, then widen until the cap holds again.
    if cursor < costs.len() {
        items.push(CompactionPlanItem {
            block_id: format!("v{array_version}w{0:04}", items.len()),
            start: cursor,
            end: costs.len(),
            depth: 0,
            extra_block_ids: Vec::new(),
        });
    }
    while items.len() > cap {
        let mut best = 0usize;
        let mut best_cost = u64::MAX;
        for i in 0..items.len().saturating_sub(1) {
            let combined: u64 = (items[i].start..items[i + 1].end)
                .map(|idx| costs.get(idx).copied().unwrap_or(0))
                .sum();
            if combined < best_cost {
                best_cost = combined;
                best = i;
            }
        }
        let end = items[best + 1].end;
        items[best].end = end;
        items.remove(best + 1);
    }
    items
}

/// Shared stateless planning for far over-budget snapshots without a block
/// table: moderately over-budget arrays keep the single summary, far over
/// budget ones split into call-budget chunks. Single-summary strategy never
/// upgrades. Unknown budgets stay single-summary upstream.
/// Empty return means the legacy single-summary mode.
pub fn stateless_plan_for_estimate(
    messages: &[Message],
    estimated: u64,
    context_limit: u64,
    limits: &CompactionLimits,
    array_version: u64,
    estimator: &wf_llm::TokenEstimator,
) -> Vec<CompactionPlanItem> {
    if context_limit == 0 {
        return Vec::new();
    }
    if is_single_summary_strategy(&compaction_strategy_name(limits)) {
        return Vec::new();
    }
    let hard_line = (context_limit as f64 * stateless_plan_factor(limits)) as u64;
    if estimated <= hard_line {
        return Vec::new();
    }
    let budget = resolve_summary_call_budget(context_limit, limits);
    let cap = plan_max_items(limits);
    let costs: Vec<u64> = messages
        .iter()
        .map(|message| wf_llm::count::estimate_message_tokens_with(message, estimator) as u64)
        .collect();
    build_stateless_plan(&costs, budget, cap, array_version)
}

/// Maximum summary-chain calls in one compaction round.
fn plan_max_items(limits: &CompactionLimits) -> usize {
    limits
        .plan_max_items
        .unwrap_or(PLAN_MAX_ITEMS_DEFAULT)
        .max(1)
}

/// Merge adjacent first-compression items in snapshot order while the
/// merged slice fits the single-call budget. Only `depth == 0` items
/// merge; re-compressions keep their identity. Merged coverage beyond the
/// primary block travels in `extra_block_ids` so the service reports one
/// outcome per covered block.
fn merge_adjacent_items(items: &mut Vec<CompactionPlanItem>, costs: &[u64], budget: u64) {
    if items.len() < 2 {
        return;
    }
    items.sort_by_key(|item| item.start);
    let mut merged: Vec<CompactionPlanItem> = Vec::with_capacity(items.len());
    for item in items.drain(..) {
        if item.depth != 0 {
            merged.push(item);
            continue;
        }
        let adjacent = merged.last_mut().filter(|prev| {
            prev.depth == 0 && prev.end == item.start && item.extra_block_ids.is_empty()
        });
        if let Some(prev) = adjacent {
            let prev_cost: u64 = (prev.start..prev.end)
                .map(|i| costs.get(i).copied().unwrap_or(0))
                .sum();
            let item_cost: u64 = (item.start..item.end)
                .map(|i| costs.get(i).copied().unwrap_or(0))
                .sum();
            if prev_cost.saturating_add(item_cost) <= budget
                && !prev.extra_block_ids.contains(&item.block_id)
                && prev.block_id != item.block_id
            {
                prev.end = item.end;
                prev.extra_block_ids.push(item.block_id);
                continue;
            }
        }
        merged.push(item);
    }
    *items = merged;
}

/// Maximum request-level directive length from a planning suggestion:
/// 2000 characters with roughly 500 estimated tokens, dual-constrained.
/// Sized against the summary-input headroom (the pipeline trims history
/// to 90% of the emission budget while the smallest single-call budget is
/// 8000 tokens): a capped directive always fits the headroom with
/// estimation error to spare, so it never eats the history budget.
/// Over either limit rejects the whole suggestion and the engine falls
/// back to the built-in plan.
pub const DIRECTIVE_MAX_CHARS: usize = 2000;
pub const DIRECTIVE_MAX_EST_TOKENS: u64 = 500;

/// A supplied directive exceeded the character or token limit.
#[derive(Debug, thiserror::Error)]
#[error("compaction directive exceeds the allowed limits")]
pub struct DirectiveTooLong;

/// Sanitize a request-level directive supplied by a compaction engine:
/// trim, drop empties, and reject over-long values under the dual
/// constraint. `Ok(None)` means no directive was supplied; `Err` means one
/// was supplied but over-long, and the caller must reject the outcome.
///
/// Default-track exemption: the length gate counts with the built-in
/// estimator on purpose. It guards a fixed character/token allowance and
/// never compares against a model window, so no frozen per-session scale
/// applies (same exemption class as the file-fold minimum-size gate).
pub fn sanitize_directive(raw: Option<&str>) -> Result<Option<String>, DirectiveTooLong> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if trimmed.chars().count() > DIRECTIVE_MAX_CHARS
        || wf_llm::TokenEstimator::default().estimate_text(trimmed) as u64
            > DIRECTIVE_MAX_EST_TOKENS
    {
        return Err(DirectiveTooLong);
    }
    Ok(Some(trimmed.to_string()))
}

/// One compaction emission: work items plus block ids to deactivate on
/// success, plus the freed token estimate the decision uses.
pub struct CompactionPlan {
    pub items: Vec<CompactionPlanItem>,
    pub drops: Vec<String>,
    pub freed_tokens: u64,
    /// True when the per-round item cap stopped construction while the
    /// reclaim target was still unmet (the remainder waits for the next
    /// settlement round).
    pub capped: bool,
    /// Request-level instruction from the planning suggestion, carried by
    /// every slice of this emission. Never stored in the pending plan;
    /// emitters move it into the signal request.
    pub directive: Option<String>,
}

impl CompactionPlan {
    pub fn empty() -> Self {
        Self {
            items: Vec::new(),
            drops: Vec::new(),
            freed_tokens: 0,
            capped: false,
            directive: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && self.drops.is_empty()
    }
}

/// Build the compaction plan for the current hot size: oldest `Raw` blocks
/// first until the hot size projects back to target, then re-compressible
/// summaries, then smallest compressed blocks for deactivation. `Raw`
/// blocks wholly inside the protected recent-turn tail are skipped outside
/// aggressive mode. `Raw` blocks are never deactivated. Aggressive mode (past
/// the hard limit) ignores the minimum interval, the recent-tail protection
/// and deactivates small blocks too.
/// Registered planning advice is consulted first for every strategy (a
/// `builtin` advisor enhances the built-in planner); any missing, failing
/// or invalid advice falls back to the built-in planner.
#[allow(clippy::too_many_arguments)]
pub fn build_plan(
    state: &CompactionState,
    view: &MessageView,
    snapshot: &[Message],
    history: &[Message],
    seqs: &[u64],
    hot_tokens: u64,
    limits: &CompactionLimits,
    aggressive: bool,
    estimator: &wf_llm::TokenEstimator,
) -> CompactionPlan {
    let thresholds = resolve_compaction_thresholds(state.window_tokens, limits);
    if state.window_tokens == 0 || hot_tokens <= thresholds.h_target {
        return CompactionPlan::empty();
    }
    // Single-summary mode keeps no layered plan: the empty plan is the
    // legacy single-summary signal, validated by the emitter holding a
    // Compact decision.
    if is_single_summary_strategy(&compaction_strategy_name(limits)) {
        return CompactionPlan::empty();
    }
    let r_min = if aggressive { 0 } else { r_min_range(limits) };
    let r_rep = r_repress(limits);
    let k_rep = k_repress(limits);
    let target_freed = hot_tokens.saturating_sub(thresholds.h_target);
    let call_budget = resolve_summary_call_budget(state.window_tokens, limits);
    let item_cap = plan_max_items(limits);
    let costs: Vec<u64> = snapshot
        .iter()
        .map(|message| wf_llm::count::estimate_message_tokens_with(message, estimator) as u64)
        .collect();
    let snap_seqs = snapshot_seq_map(view, snapshot, history, seqs);
    let present: HashSet<u64> = snap_seqs.iter().filter_map(|s| *s).collect();
    let mut present_index: HashMap<u64, usize> = HashMap::new();
    for (index, seq) in snap_seqs.iter().enumerate() {
        if let Some(seq) = seq {
            present_index.entry(*seq).or_insert(index);
        }
    }
    let mut plan = CompactionPlan::empty();
    let mut raws: Vec<&CompressionBlock> = state
        .blocks
        .iter()
        .filter(|b| {
            b.active
                && b.state == BlockState::Raw
                && b.size_tokens >= r_min
                && b.spans
                    .iter()
                    .flat_map(|span| span.start..=span.end)
                    .all(|seq| present.contains(&seq))
        })
        .collect();
    // Oldest blocks first: reclaiming older work keeps the recent working
    // tail visible, unlike a largest-first order that can pick the freshest
    // large block. Blocks wholly inside the protected recent-turn tail are
    // skipped outside aggressive mode; a merged block that crosses the tail
    // stays eligible because its spans cannot be split without breaking the
    // block contract.
    raws.sort_by_key(|b| {
        b.spans
            .iter()
            .map(|span| span.start)
            .min()
            .unwrap_or(u64::MAX)
    });
    let recent_messages = limits
        .recent_raw_turns
        .unwrap_or(RECENT_RAW_TURNS_DEFAULT)
        .saturating_mul(2);
    let protected_from = snapshot.len().saturating_sub(recent_messages);
    for block in raws {
        if plan.freed_tokens >= target_freed || plan.items.len() >= item_cap {
            break;
        }
        let mut lo = usize::MAX;
        let mut hi = 0usize;
        for span in &block.spans {
            for seq in span.start..=span.end {
                if let Some(index) = present_index.get(&seq) {
                    lo = lo.min(*index);
                    hi = hi.max(*index);
                }
            }
        }
        if lo == usize::MAX {
            continue;
        }
        if !aggressive && protected_from > 0 && lo >= protected_from {
            continue;
        }
        plan.freed_tokens = plan.freed_tokens.saturating_add(block.size_tokens);
        // Split oversized blocks against the single-call budget so one
        // item always fits a summary call; a lone oversized message
        // still progresses on its own.
        let mut cursor = lo;
        while cursor <= hi && plan.items.len() < item_cap {
            let mut end = cursor;
            let mut acc = 0u64;
            while end <= hi {
                let cost = costs.get(end).copied().unwrap_or(0);
                if acc > 0 && acc.saturating_add(cost) > call_budget {
                    break;
                }
                acc = acc.saturating_add(cost);
                end = end.saturating_add(1);
            }
            if end == cursor {
                end = end.saturating_add(1);
            }
            plan.items.push(CompactionPlanItem {
                block_id: block.block_id.clone(),
                start: cursor,
                end,
                depth: 0,
                extra_block_ids: Vec::new(),
            });
            cursor = end;
        }
    }
    merge_adjacent_items(&mut plan.items, &costs, call_budget);
    if plan.freed_tokens < target_freed {
        let mut repress: Vec<&CompressionBlock> = state
            .blocks
            .iter()
            .filter(|b| {
                b.active
                    && b.state == BlockState::Compressed
                    && b.size_tokens > r_rep
                    && b.repress_count < k_rep
                    && !b.summary_message_id.is_empty()
                    && snapshot.iter().any(|m| m.id == b.summary_message_id)
            })
            .collect();
        repress.sort_by_key(|b| std::cmp::Reverse(b.size_tokens));
        for block in repress {
            if plan.freed_tokens >= target_freed || plan.items.len() >= item_cap {
                break;
            }
            let index = snapshot
                .iter()
                .position(|m| m.id == block.summary_message_id);
            let Some(index) = index else { continue };
            plan.freed_tokens = plan.freed_tokens.saturating_add(block.size_tokens / 2);
            plan.items.push(CompactionPlanItem {
                block_id: block.block_id.clone(),
                start: index,
                end: index.saturating_add(1),
                depth: block.repress_count.saturating_add(1),
                extra_block_ids: Vec::new(),
            });
        }
    }
    if plan.freed_tokens < target_freed {
        let mut small: Vec<&CompressionBlock> = state
            .blocks
            .iter()
            .filter(|b| {
                b.active && (b.state == BlockState::Compressed || b.state == BlockState::Sealed)
            })
            .collect();
        small.sort_by_key(|b| b.size_tokens);
        for block in small {
            if plan.freed_tokens >= target_freed {
                break;
            }
            plan.freed_tokens = plan.freed_tokens.saturating_add(block.size_tokens);
            plan.drops.push(block.block_id.clone());
        }
    }
    plan.capped = plan.items.len() >= item_cap && plan.freed_tokens < target_freed;
    plan
}

/// Whether a plan covers its snapshot: every item names a non-empty block
/// and stays inside the snapshot bounds. Pure validator for the string-id
/// contract between emitters, templates and services.
pub fn plan_covers_snapshot(plan: &CompactionPlan, snapshot_len: usize) -> bool {
    plan.items
        .iter()
        .all(|item| !item.block_id.is_empty() && item.start < item.end && item.end <= snapshot_len)
}

/// Whether every outcome names a block from the pending plan. An empty
/// plan means the legacy single-summary path with no block contract, so it
/// matches any outcome batch.
pub fn outcomes_match_plan(outcomes: &[BlockOutcome], plan: &[CompactionPlanItem]) -> bool {
    if plan.is_empty() {
        return true;
    }
    outcomes
        .iter()
        .all(|outcome| plan.iter().any(|item| item.block_id == outcome.block_id))
}
