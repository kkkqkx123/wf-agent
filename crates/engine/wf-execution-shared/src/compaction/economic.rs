//! Expected-value compaction engine.
//!
//! An opt-in [`CompactionEngine`] that decides *whether* to compact from the
//! economic payoff of the reclaim rather than from a bare threshold crossing.
//! The physical hard-window valve is preserved: once the hot size reaches the
//! hard line the engine always compacts so the window can never overflow. The
//! economic gate only decides the non-urgent band between the compact line and
//! the hard line, where "not compacting yet" is still safe.
//!
//! The engine is selected by name through `compaction.engine = "economic"`
//! and parameterised through `compaction.engine_config`. The default engine
//! (`builtin`) is untouched, so the two run side by side for A/B comparison.
//!
//! Cost is expressed in cache-equivalent tokens: cheaper cached-prefix reads
//! and the prefix-invalidation cost of rewriting an early message are folded
//! into one comparable unit, mirroring how tiered KV-cache pricing behaves.

use async_trait::async_trait;
use wf_types::message::{BlockState, CompactionState, SeqRange};

use super::decision::{decide_compaction, CompactionDecision};
use super::engine::{
    CompactionCall, CompactionEngine, CompactionEngineResult, CompactionOutcome,
    EngineCapabilities, ManualRequest, ProgressSink, ViewPlan,
};
use super::estimator::ReuseEstimator;
use super::plan::{build_plan, stateless_plan_for_estimate, CompactionPlan};
use super::strategy::{compaction_strategy_name, is_single_summary_strategy};

/// Engine name used in `compaction.engine` configuration.
pub const ECONOMIC_ENGINE_NAME: &str = "economic";

/// Default reload slice used to estimate one re-read round trip when a block is
/// compressed and later needed again.
const DEFAULT_RELOAD_SLICE_TOKENS: f64 = 1_000.0;
/// Tool-call input overhead of one re-read round trip.
const ROUNDTRIP_IN_TOKENS: f64 = 400.0;
/// Tool-call output plus reasoning overhead of one re-read round trip.
const ROUNDTRIP_OUT_TOKENS: f64 = 350.0;
/// Expected retention when an existing summary is re-compressed: the new
/// summary keeps roughly this share of the covered summary tokens. Used
/// to price a plan before any summary exists.
const REPRESS_EXPECTED_RATIO: f64 = 0.35;

/// Tunable economic parameters. Every field has a conservative default so an
/// empty `engine_config` still yields a working engine; `from_config` overrides
/// from a JSON object. Values that fail to parse or fall out of range fall back
/// to the default, so a malformed config can never disable the physical valve.
#[derive(Debug, Clone, PartialEq)]
pub struct EconomicPolicy {
    /// `[uncached_input, cached_input, output]` price per million tokens.
    pub price_rates: [f64; 3],
    /// Multiplier applied to uncached input price when writing cache.
    pub cache_write_multiplier: f64,
    /// Optional tiered-pricing cliff in tokens: crossing it multiplies the
    /// input price. When set, compaction that lands the hot size below the
    /// cliff is treated as beneficial.
    pub pricing_cliff_tokens: Option<u64>,
    /// Conservatism multiplier on the compaction cost (higher = wait longer).
    pub lambda: f64,
    /// Extra multiplier on the first active-work trigger so recent working
    /// memory is not reclaimed on marginal savings.
    pub active_work_hysteresis: f64,
    /// Reuse horizon in steps: how many future turns a reclaimed token is
    /// expected to keep saving.
    pub reuse_tau_steps: f64,
    /// Fraction of removed tokens retained by the summary.
    pub summary_ratio: f64,
    /// Expected summary output size in tokens.
    pub compact_out_tokens: f64,
    /// Ingest offload re-read prior, shared with tool-output distillation.
    /// The compaction gate no longer prices its expected rework cost with this
    /// value; it derives the probability from `reuse_tau_steps` instead (see
    /// `rework_probability`). Retained so one `engine_config.offload_q` still
    /// tunes ingest offloading.
    pub offload_q: f64,
    /// Minimum number of future calls a saving is amortised over.
    pub min_payback_calls: u64,
    /// Multiple of the reuse horizon used to derive payback calls.
    pub payback_tau_mult: f64,
    /// Preemptive cliff headroom ratio: when the hot size sits within this
    /// fraction below the cliff and the reclaim lands under it, compaction is
    /// treated as beneficial before the price actually doubles.
    pub cliff_headroom_ratio: f64,
    /// Minimum compressed-block samples before the summary retention ratio and
    /// summary output size are calibrated from observed blocks.
    pub min_calibration_samples: u32,
}

impl Default for EconomicPolicy {
    fn default() -> Self {
        Self {
            // Neutral mid-tier reference price; hosts should pass real rates.
            price_rates: [3.0, 0.3, 15.0],
            cache_write_multiplier: 1.0,
            pricing_cliff_tokens: None,
            lambda: 1.0,
            active_work_hysteresis: 2.0,
            reuse_tau_steps: 10.0,
            summary_ratio: 0.08,
            compact_out_tokens: 1_000.0,
            offload_q: 0.10,
            min_payback_calls: 20,
            payback_tau_mult: 3.0,
            cliff_headroom_ratio: 0.0,
            min_calibration_samples: 2,
        }
    }
}

/// Why the economic gate reached its verdict, plus the numbers behind it. Kept
/// explicit so decisions stay auditable during A/B evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct EconomicAssessment {
    /// Whether compaction pays off now.
    pub should_compact: bool,
    /// Net tokens saved per future turn after the summary retention ratio.
    pub net_saved_tokens: f64,
    /// Cache-equivalent fixed cost of one compaction.
    pub fixed_cost: f64,
    /// Expected re-read cost weighted by the re-read probability.
    pub expected_rework_cost: f64,
    /// Re-read probability used for the expected rework cost. Derived from the
    /// reuse horizon, not the ingest offload prior, so the gate reflects how
    /// soon reclaimed content is expected to be needed again.
    pub rework_prob_used: f64,
    /// Payback calls the saving is amortised over.
    pub payback_calls: u64,
    /// Amortised benefit (`net_saved_tokens * payback_calls`).
    pub benefit: f64,
    /// Gated cost (`lambda * (fixed + expected_rework) * hysteresis`).
    pub cost: f64,
    /// Whether the verdict was forced by a pricing cliff.
    pub cliff_triggered: bool,
    /// Summary retention ratio actually used (calibrated when available).
    pub summary_ratio_used: f64,
    /// Summary output size actually used.
    pub compact_out_used: f64,
    /// Hysteresis multiplier actually applied.
    pub hysteresis_used: f64,
}

/// Per-conversation estimates calibrated from the live compaction state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectiveEstimates {
    /// Summary retention ratio (kept tokens / removed tokens).
    pub summary_ratio: f64,
    /// Summary output size in tokens.
    pub compact_out_tokens: f64,
    /// Fraction of reclaimable tokens that are active raw work.
    pub active_fraction: f64,
}

impl EconomicPolicy {
    /// Parse overrides from a JSON object. Unknown or ill-typed fields keep the
    /// default; out-of-range values are clamped to keep the model sane.
    pub fn from_config(config: &serde_json::Value) -> Self {
        let mut policy = Self::default();
        let Some(obj) = config.as_object() else {
            return policy;
        };
        if let Some(rates) = obj.get("price_rates").and_then(|v| v.as_array()) {
            if rates.len() == 3 {
                if let (Some(a), Some(b), Some(c)) =
                    (rates[0].as_f64(), rates[1].as_f64(), rates[2].as_f64())
                {
                    if a >= 0.0 && b > 0.0 && c >= 0.0 {
                        policy.price_rates = [a, b, c];
                    }
                }
            }
        }
        if let Some(v) = obj.get("cache_write_multiplier").and_then(|v| v.as_f64()) {
            if v > 0.0 {
                policy.cache_write_multiplier = v;
            }
        }
        if let Some(v) = obj.get("pricing_cliff_tokens").and_then(|v| v.as_u64()) {
            if v > 0 {
                policy.pricing_cliff_tokens = Some(v);
            }
        }
        if let Some(v) = obj.get("lambda").and_then(|v| v.as_f64()) {
            if v > 0.0 {
                policy.lambda = v;
            }
        }
        if let Some(v) = obj.get("active_work_hysteresis").and_then(|v| v.as_f64()) {
            if v > 0.0 {
                policy.active_work_hysteresis = v;
            }
        }
        if let Some(v) = obj.get("reuse_tau_steps").and_then(|v| v.as_f64()) {
            if v > 0.0 {
                policy.reuse_tau_steps = v;
            }
        }
        if let Some(v) = obj.get("summary_ratio").and_then(|v| v.as_f64()) {
            if (0.0..1.0).contains(&v) {
                policy.summary_ratio = v;
            }
        }
        if let Some(v) = obj.get("compact_out_tokens").and_then(|v| v.as_f64()) {
            if v > 0.0 {
                policy.compact_out_tokens = v;
            }
        }
        if let Some(v) = obj.get("offload_q").and_then(|v| v.as_f64()) {
            if (0.0..=1.0).contains(&v) {
                policy.offload_q = v;
            }
        }
        if let Some(v) = obj.get("min_payback_calls").and_then(|v| v.as_u64()) {
            if v > 0 {
                policy.min_payback_calls = v;
            }
        }
        if let Some(v) = obj.get("payback_tau_mult").and_then(|v| v.as_f64()) {
            if v > 0.0 {
                policy.payback_tau_mult = v;
            }
        }
        if let Some(v) = obj.get("cliff_headroom_ratio").and_then(|v| v.as_f64()) {
            if (0.0..1.0).contains(&v) {
                policy.cliff_headroom_ratio = v;
            }
        }
        if let Some(v) = obj.get("min_calibration_samples").and_then(|v| v.as_u64()) {
            if v > 0 {
                policy.min_calibration_samples = v as u32;
            }
        }
        policy
    }

    /// Cache-equivalent cost of one compaction turn plus the suffix rewrite that
    /// invalidating an early prefix forces on every kept message after it.
    pub fn fixed_compaction_cost(
        &self,
        input_after: f64,
        compact_out: f64,
        suffix_rewrite: f64,
    ) -> f64 {
        let [r_in, r_cached, r_out] = self.price_rates;
        let r_c = r_cached.max(1e-9);
        let k_out = r_out / r_c;
        let k_rewrite = ((r_in * self.cache_write_multiplier - r_cached) / r_c).max(0.0);
        (input_after.max(0.0) + k_out * compact_out.max(0.0) + k_rewrite * suffix_rewrite.max(0.0))
            .max(1.0)
    }

    /// Cache-equivalent cost of one re-read round trip that reloads `item`
    /// tokens of reclaimed content.
    pub fn rework_cost(&self, latest: f64, item: f64) -> f64 {
        let [r_in, r_cached, r_out] = self.price_rates;
        let r_c = r_cached.max(1e-9);
        let k_out = r_out / r_c;
        let k_in = (r_in * self.cache_write_multiplier) / r_c;
        let k_rewrite = (k_in - 1.0).max(0.0);
        (latest.max(0.0)
            + k_out * ROUNDTRIP_OUT_TOKENS
            + k_rewrite * ROUNDTRIP_IN_TOKENS
            + k_in * item.max(0.0))
        .max(1.0)
    }

    /// Assess whether compacting `freable_tokens` out of `hot_tokens` pays off
    /// using the policy's static priors and full hysteresis.
    pub fn assess(
        &self,
        hot_tokens: u64,
        freable_tokens: u64,
        suffix_tokens: u64,
    ) -> EconomicAssessment {
        self.assess_inner(
            hot_tokens,
            freable_tokens,
            suffix_tokens,
            self.summary_ratio,
            self.compact_out_tokens,
            self.active_work_hysteresis,
        )
    }

    /// Assess with estimates calibrated from the live compaction state and a
    /// hysteresis scaled by the active-work share (P1-2 / P1-3).
    pub fn assess_with_state(
        &self,
        state: &CompactionState,
        hot_tokens: u64,
        freable_tokens: u64,
        suffix_tokens: u64,
    ) -> EconomicAssessment {
        let est = self.derive_estimates(state);
        let hysteresis = 1.0 + (self.active_work_hysteresis - 1.0) * est.active_fraction;
        self.assess_inner(
            hot_tokens,
            freable_tokens,
            suffix_tokens,
            est.summary_ratio,
            est.compact_out_tokens,
            hysteresis.max(1.0),
        )
    }

    /// Assess a reclaim that has already been priced as a net figure:
    /// `net_freable_tokens` is the expected hot-size reduction after the
    /// replacement summaries are kept, and `suffix_rewrite_tokens` is the
    /// retained content after the first removed message that a rewrite
    /// would re-bill uncached. The gate uses this form with per-plan
    /// quantities; `compact_out_override` replaces the calibrated
    /// average summary size with the plan's own expected total.
    pub fn assess_net_with_state(
        &self,
        state: &CompactionState,
        hot_tokens: u64,
        net_freable_tokens: u64,
        suffix_rewrite_tokens: u64,
        compact_out_override: Option<f64>,
    ) -> EconomicAssessment {
        let est = self.derive_estimates(state);
        let hysteresis = 1.0 + (self.active_work_hysteresis - 1.0) * est.active_fraction;
        self.assess_core(
            hot_tokens,
            net_freable_tokens as f64,
            net_freable_tokens,
            suffix_rewrite_tokens,
            est.summary_ratio,
            compact_out_override.unwrap_or(est.compact_out_tokens),
            hysteresis.max(1.0),
        )
    }

    fn assess_inner(
        &self,
        hot_tokens: u64,
        freable_tokens: u64,
        suffix_tokens: u64,
        summary_ratio: f64,
        compact_out_tokens: f64,
        hysteresis: f64,
    ) -> EconomicAssessment {
        let net_saved_tokens = (freable_tokens as f64 * (1.0 - summary_ratio)).max(0.0);
        self.assess_core(
            hot_tokens,
            net_saved_tokens,
            freable_tokens,
            suffix_tokens,
            summary_ratio,
            compact_out_tokens,
            hysteresis,
        )
    }

    fn assess_core(
        &self,
        hot_tokens: u64,
        net_saved_tokens: f64,
        cliff_freable_tokens: u64,
        suffix_tokens: u64,
        summary_ratio: f64,
        compact_out_tokens: f64,
        hysteresis: f64,
    ) -> EconomicAssessment {
        let fixed_cost =
            self.fixed_compaction_cost(hot_tokens as f64, compact_out_tokens, suffix_tokens as f64);
        let rework = self.rework_cost(hot_tokens as f64, DEFAULT_RELOAD_SLICE_TOKENS);
        let rework_prob = self.rework_probability();
        let expected_rework_cost = rework_prob * rework;
        let payback_calls = self
            .min_payback_calls
            .max((self.payback_tau_mult * self.reuse_tau_steps).round() as u64);
        let benefit = net_saved_tokens * payback_calls as f64;
        let cost = self.lambda * (fixed_cost + expected_rework_cost) * hysteresis;

        let mut cliff_triggered = false;
        let mut should_compact = net_saved_tokens > 0.0 && benefit >= cost;
        if let Some(cliff) = self.pricing_cliff_tokens {
            let low = ((cliff as f64) * (1.0 - self.cliff_headroom_ratio)).floor() as u64;
            let near_or_above = hot_tokens >= low;
            let lands_below = hot_tokens.saturating_sub(cliff_freable_tokens) <= cliff;
            if near_or_above && lands_below && net_saved_tokens > 0.0 {
                cliff_triggered = true;
                should_compact = true;
            }
        }

        EconomicAssessment {
            should_compact,
            net_saved_tokens,
            fixed_cost,
            expected_rework_cost,
            rework_prob_used: rework_prob,
            payback_calls,
            benefit,
            cost,
            cliff_triggered,
            summary_ratio_used: summary_ratio,
            compact_out_used: compact_out_tokens,
            hysteresis_used: hysteresis,
        }
    }

    /// Probability that a reclaimed token is needed again on the next turn,
    /// derived from the reuse horizon as `1 - exp(-1 / tau)`. The compaction
    /// gate prices its expected rework with this instead of the ingest
    /// `offload_q`, which describes distilled tool output rather than archived
    /// conversation blocks. A longer horizon means content is reused less
    /// often, so the probability shrinks and stays consistent with the
    /// `payback_calls = payback_tau_mult * tau` amortisation.
    fn rework_probability(&self) -> f64 {
        let tau = self.reuse_tau_steps.max(1.0);
        (1.0 - (-1.0 / tau).exp()).clamp(0.0, 1.0)
    }

    /// Derive per-conversation estimates from the live compaction state. The
    /// summary retention ratio and summary output size are calibrated from
    /// already-compressed blocks once `min_calibration_samples` are observed;
    /// the active raw-work token share scales the hysteresis so recent working
    /// memory is protected only in proportion (P1-2 / P1-3).
    pub fn derive_estimates(&self, state: &CompactionState) -> EffectiveEstimates {
        let mut ratio_src = 0.0f64;
        let mut ratio_size = 0.0f64;
        let mut ratio_samples = 0u32;
        let mut out_sum = 0.0f64;
        let mut active_raw_tokens = 0u64;
        let mut active_tokens = 0u64;
        for block in &state.blocks {
            if !block.active {
                continue;
            }
            active_tokens += block.size_tokens;
            if block.state == BlockState::Compressed && block.source_tokens > 0 {
                ratio_src += block.source_tokens as f64;
                ratio_size += block.size_tokens as f64;
                out_sum += block.size_tokens as f64;
                ratio_samples += 1;
            } else if block.state == BlockState::Raw {
                active_raw_tokens += block.size_tokens;
            }
        }
        let mut summary_ratio = self.summary_ratio;
        if ratio_samples >= self.min_calibration_samples && ratio_src > 0.0 {
            summary_ratio = (ratio_size / ratio_src).clamp(0.03, 0.35);
        }
        let mut compact_out_tokens = self.compact_out_tokens;
        if ratio_samples >= self.min_calibration_samples && ratio_samples > 0 {
            compact_out_tokens = (out_sum / ratio_samples as f64).clamp(300.0, 4500.0);
        }
        let active_fraction = if active_tokens > 0 {
            (active_raw_tokens as f64 / active_tokens as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };
        EffectiveEstimates {
            summary_ratio,
            compact_out_tokens,
            active_fraction,
        }
    }
}

/// Expected-value compaction engine. Physical hard-window safety is preserved;
/// the economic gate only trims non-urgent compactions that do not pay back.
#[derive(Debug, Clone, Default)]
pub struct EconomicEngine {
    policy: EconomicPolicy,
    /// Most recent gate assessment, kept for audit and offline evaluation.
    /// Bounded to one entry by construction: shadow and calibration
    /// consumers read it after each settlement instead of accumulating a
    /// history inside the engine.
    last_assessment: std::sync::Arc<std::sync::Mutex<Option<EconomicAssessment>>>,
    /// Online estimator bank seeded from the policy priors; adapts the reuse
    /// horizon and offload re-read probability from observed events.
    estimator: std::sync::Arc<std::sync::Mutex<ReuseEstimator>>,
}

impl EconomicEngine {
    pub fn new(policy: EconomicPolicy) -> Self {
        let estimator = ReuseEstimator::from_prior(policy.reuse_tau_steps, policy.offload_q);
        Self {
            policy,
            last_assessment: std::sync::Arc::default(),
            estimator: std::sync::Arc::new(std::sync::Mutex::new(estimator)),
        }
    }

    pub fn policy(&self) -> &EconomicPolicy {
        &self.policy
    }

    /// The assessment from the most recent economic gate verdict, if this
    /// engine has gated a call. Hosts and evaluation harnesses read it to
    /// attribute holds without widening the engine trait contract.
    pub fn last_assessment(&self) -> Option<EconomicAssessment> {
        self.last_assessment
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
    }

    /// Take the most recent gate assessment, clearing the slot. Replay
    /// and shadow consumers use this so a verdict from an earlier
    /// settlement is never attributed to a later one.
    pub fn take_last_assessment(&self) -> Option<EconomicAssessment> {
        self.last_assessment
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// Current `(reuse_tau_steps, offload_q)` from the online estimator bank.
    fn current_estimates(&self) -> (f64, f64) {
        match self.estimator.lock() {
            Ok(est) => (est.tau(), est.offload_q()),
            Err(_) => (self.policy.reuse_tau_steps, self.policy.offload_q),
        }
    }

    /// Feed one observed reuse distance (steps back a compacted block was read
    /// again) so the reuse horizon adapts online. No-op on a poisoned lock.
    pub fn feed_reuse(&self, distance_steps: f64) {
        if let Ok(mut est) = self.estimator.lock() {
            est.observe_reuse(distance_steps);
        }
    }

    /// Feed one observed offload outcome (`true` = content was read back later)
    /// so the re-read probability adapts online. No-op on a poisoned lock.
    pub fn feed_offload(&self, reread: bool) {
        if let Ok(mut est) = self.estimator.lock() {
            est.observe_offload(reread);
        }
    }

    /// Current learned `(reuse_tau_steps, offload_q)` snapshot for audit and
    /// offline evaluation.
    pub fn estimate_snapshot(&self) -> (f64, f64) {
        self.current_estimates()
    }

    /// Build the plan-shaped outcome for a compaction decision. Returns `None`
    /// when the planner produced no work outside the legacy single-summary mode.
    fn plan_outcome(
        &self,
        call: &CompactionCall<'_>,
        progress: &dyn ProgressSink,
        aggressive: bool,
    ) -> CompactionEngineResult<Option<CompactionOutcome>> {
        let plan = build_plan(
            call.state,
            call.view,
            call.messages,
            call.history,
            call.seqs,
            call.hot_tokens,
            call.limits,
            aggressive,
            call.estimator,
        );
        let single_summary = is_single_summary_strategy(&compaction_strategy_name(call.limits));
        if plan.is_empty() && !single_summary {
            progress.report("hold", 1.0);
            return Ok(None);
        }
        progress.report("plan", 1.0);
        Ok(Some(CompactionOutcome::View(ViewPlan {
            items: plan.items,
            drops: plan.drops,
            directive: plan.directive,
            capped: plan.capped,
            aggressive,
            freed_tokens: plan.freed_tokens,
        })))
    }

    /// Price one concrete plan: expected net reclaim (covered and
    /// dropped tokens minus the summaries that replace them), the
    /// retained suffix a prefix rewrite would re-bill (kept messages
    /// after the first removed one), and the expected summary total.
    /// Pricing the plan as built — instead of trusting the planner's
    /// gross freed figure — keeps a single merged raw block from
    /// presenting its whole size as net saving at face value.
    fn gate_inputs(&self, call: &CompactionCall<'_>, plan: &CompactionPlan) -> (u64, u64, f64) {
        let costs: Vec<u64> = call
            .messages
            .iter()
            .map(|m| wf_llm::count::estimate_message_tokens_with(m, call.estimator) as u64)
            .collect();
        let estimates = self.policy.derive_estimates(call.state);
        let mut removed: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
        let mut covered_total = 0u64;
        let mut expected_summary = 0.0f64;
        for item in &plan.items {
            let Some((start, end)) = item.clamped_range(costs.len()) else {
                continue;
            };
            let covered_item: u64 = costs[start..end].iter().sum();
            for index in start..end {
                if removed.insert(index) {
                    covered_total += costs[index];
                }
            }
            expected_summary += if item.depth == 0 {
                (covered_item as f64 * estimates.summary_ratio)
                    .round()
                    .clamp(300.0, 1_800.0)
            } else {
                (covered_item as f64 * REPRESS_EXPECTED_RATIO)
                    .round()
                    .clamp(400.0, 4_500.0)
            };
        }
        let mut dropped_tokens = 0u64;
        for block_id in &plan.drops {
            let Some(block) = call
                .state
                .blocks
                .iter()
                .find(|b| b.active && &b.block_id == block_id)
            else {
                continue;
            };
            dropped_tokens += block.size_tokens;
            if !block.summary_message_id.is_empty() {
                if let Some(index) = call
                    .messages
                    .iter()
                    .position(|m| m.id == block.summary_message_id)
                {
                    removed.insert(index);
                }
            }
        }
        let suffix_rewrite = match removed.iter().next() {
            Some(&first) => costs
                .iter()
                .enumerate()
                .skip(first)
                .filter(|(index, _)| !removed.contains(index))
                .map(|(_, cost)| *cost)
                .sum(),
            None => 0,
        };
        let gross = covered_total.saturating_add(dropped_tokens);
        let net = gross.saturating_sub(expected_summary.round() as u64);
        (net, suffix_rewrite, expected_summary)
    }

    fn record_assessment(&self, assessment: &EconomicAssessment) {
        if let Ok(mut slot) = self.last_assessment.lock() {
            *slot = Some(assessment.clone());
        }
    }

    /// Gate assessment for one concrete plan, recorded for audit.
    fn gate_assessment(
        &self,
        call: &CompactionCall<'_>,
        plan: &CompactionPlan,
    ) -> EconomicAssessment {
        let (net, suffix_rewrite, expected_summary) = self.gate_inputs(call, plan);
        // Price the plan against the online-adapted reuse horizon: the horizon
        // evolves from observed reuse events and now drives the expected rework
        // probability directly, instead of the static ingest offload prior.
        let (tau, _offload_q) = self.current_estimates();
        let tuned = EconomicPolicy {
            reuse_tau_steps: tau,
            ..self.policy.clone()
        };
        let assessment = tuned.assess_net_with_state(
            call.state,
            call.hot_tokens,
            net,
            suffix_rewrite,
            Some(expected_summary),
        );
        self.record_assessment(&assessment);
        assessment
    }

    /// Economic gate for the non-urgent band. Returns whether compaction pays.
    fn deserves_compaction(&self, call: &CompactionCall<'_>, plan: &CompactionPlan) -> bool {
        self.gate_assessment(call, plan).should_compact
    }

    /// Pre-threshold cliff evaluation. When the hot view approaches a
    /// configured pricing cliff from below, every future turn past the
    /// cliff is billed at the multiplied rate, so waiting for the
    /// compact line forfeits the recovery even when the reclaim itself
    /// is profitable. This path only *evaluates earlier* under the same
    /// profitability test; sliver reclaims that cannot pay back stay
    /// held, and single-summary mode (no layered plan to price) opts out.
    fn cliff_early_outcome(
        &self,
        call: &CompactionCall<'_>,
        progress: &dyn ProgressSink,
    ) -> CompactionEngineResult<Option<CompactionOutcome>> {
        let Some(cliff) = self.policy.pricing_cliff_tokens else {
            return Ok(None);
        };
        let low = ((cliff as f64) * (1.0 - self.policy.cliff_headroom_ratio)).floor() as u64;
        if call.hot_tokens < low {
            return Ok(None);
        }
        if is_single_summary_strategy(&compaction_strategy_name(call.limits)) {
            return Ok(None);
        }
        progress.report("cliff-eval", 0.0);
        let plan = build_plan(
            call.state,
            call.view,
            call.messages,
            call.history,
            call.seqs,
            call.hot_tokens,
            call.limits,
            false,
            call.estimator,
        );
        if plan.is_empty() {
            progress.report("hold", 1.0);
            return Ok(None);
        }
        let assessment = self.gate_assessment(call, &plan);
        if assessment.cliff_triggered && assessment.benefit >= assessment.cost {
            progress.report("plan", 1.0);
            return Ok(Some(CompactionOutcome::View(ViewPlan {
                items: plan.items,
                drops: plan.drops,
                directive: plan.directive,
                capped: plan.capped,
                aggressive: false,
                freed_tokens: plan.freed_tokens,
            })));
        }
        progress.report("hold-economic", 1.0);
        Ok(None)
    }
}

#[async_trait]
impl CompactionEngine for EconomicEngine {
    fn name(&self) -> &str {
        ECONOMIC_ENGINE_NAME
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities::default()
    }

    fn observe_reuse(&self, distance_steps: f64) {
        self.feed_reuse(distance_steps);
    }

    fn observe_offload(&self, reread: bool) {
        self.feed_offload(reread);
    }

    fn reuse_prior(&self) -> Option<(f64, f64)> {
        Some(self.estimate_snapshot())
    }

    async fn compact_if_needed(
        &self,
        call: &CompactionCall<'_>,
        progress: &dyn ProgressSink,
    ) -> CompactionEngineResult<Option<CompactionOutcome>> {
        progress.report("decide", 0.0);
        let decision = decide_compaction(call.hot_tokens, call.state, call.limits);
        let CompactionDecision::Compact { aggressive } = decision else {
            // Below the compact line the only early trigger is a pricing
            // cliff the guard band is about to cross.
            if matches!(decision, CompactionDecision::Hold) {
                return self.cliff_early_outcome(call, progress);
            }
            return Ok(None);
        };

        // Single-summary strategy keeps the legacy threshold-only behaviour;
        // there is no block plan whose reclaim the economic gate can weigh.
        if is_single_summary_strategy(&compaction_strategy_name(call.limits)) {
            return self.plan_outcome(call, progress, aggressive);
        }

        // Build the plan first so the economic gate weighs the actual reclaim.
        let plan = build_plan(
            call.state,
            call.view,
            call.messages,
            call.history,
            call.seqs,
            call.hot_tokens,
            call.limits,
            aggressive,
            call.estimator,
        );
        if plan.is_empty() {
            progress.report("hold", 1.0);
            return Ok(None);
        }

        // The hard-window valve always compacts: overflow safety is not traded
        // for economy. Only the non-urgent band is subject to the economic gate.
        if !aggressive && !self.deserves_compaction(call, &plan) {
            progress.report("hold-economic", 1.0);
            return Ok(None);
        }

        progress.report("plan", 1.0);
        Ok(Some(CompactionOutcome::View(ViewPlan {
            items: plan.items,
            drops: plan.drops,
            directive: plan.directive,
            capped: plan.capped,
            aggressive,
            freed_tokens: plan.freed_tokens,
        })))
    }

    async fn compact_now(
        &self,
        call: &CompactionCall<'_>,
        progress: &dyn ProgressSink,
        request: &ManualRequest,
    ) -> CompactionEngineResult<CompactionOutcome> {
        progress.report("manual", 0.0);
        // Manual compaction is an explicit operator request: skip the economic
        // gate and honour `force` exactly like the built-in engine.
        self.plan_outcome(call, progress, request.force)
            .map(|outcome| outcome.unwrap_or(CompactionOutcome::Noop))
    }

    async fn compact_region(
        &self,
        call: &CompactionCall<'_>,
        progress: &dyn ProgressSink,
        _range: SeqRange,
    ) -> CompactionEngineResult<CompactionOutcome> {
        progress.report("region", 0.0);
        let items = stateless_plan_for_estimate(
            call.messages,
            call.hot_tokens,
            call.context_limit,
            call.limits,
            call.version,
            call.estimator,
        );
        if items.is_empty() {
            return Ok(CompactionOutcome::Noop);
        }
        progress.report("region-plan", 1.0);
        Ok(CompactionOutcome::View(ViewPlan {
            items,
            drops: Vec::new(),
            directive: None,
            capped: false,
            aggressive: true,
            freed_tokens: 0,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_policy_is_stable() {
        let p = EconomicPolicy::default();
        assert_eq!(p.price_rates, [3.0, 0.3, 15.0]);
        assert_eq!(p.lambda, 1.0);
        assert_eq!(p.active_work_hysteresis, 2.0);
        assert!(p.pricing_cliff_tokens.is_none());
    }

    #[test]
    fn config_overrides_and_rejects_bad_values() {
        let p = EconomicPolicy::from_config(&json!({
            "price_rates": [2.5, 0.25, 15.0],
            "lambda": 1.5,
            "summary_ratio": 0.2,
            "pricing_cliff_tokens": 200000,
            "offload_q": 2.0,
            "cache_write_multiplier": -1.0,
        }));
        assert_eq!(p.price_rates, [2.5, 0.25, 15.0]);
        assert_eq!(p.lambda, 1.5);
        assert_eq!(p.summary_ratio, 0.2);
        assert_eq!(p.pricing_cliff_tokens, Some(200_000));
        // Out-of-range values keep defaults.
        assert_eq!(p.offload_q, 0.10);
        assert_eq!(p.cache_write_multiplier, 1.0);
    }

    #[test]
    fn fixed_cost_is_positive_and_grows_with_input() {
        let p = EconomicPolicy::default();
        let small = p.fixed_compaction_cost(10_000.0, 1_000.0, 5_000.0);
        let large = p.fixed_compaction_cost(100_000.0, 1_000.0, 5_000.0);
        assert!(small >= 1.0);
        assert!(large > small);
    }

    #[test]
    fn rework_cost_is_positive_and_grows_with_latest() {
        let p = EconomicPolicy::default();
        let small = p.rework_cost(10_000.0, 1_000.0);
        let large = p.rework_cost(100_000.0, 1_000.0);
        assert!(small >= 1.0);
        assert!(large > small);
    }

    #[test]
    fn large_reclaim_compacts_even_with_hysteresis() {
        let p = EconomicPolicy::default();
        // A large reclaim from a mostly-full window pays back quickly.
        let a = p.assess(800_000, 400_000, 400_000);
        assert!(a.net_saved_tokens > 0.0);
        assert!(a.should_compact, "large reclaim should pay back: {a:?}");
    }

    #[test]
    fn tiny_reclaim_holds_when_not_paying_back() {
        let p = EconomicPolicy::default();
        // A tiny reclaim cannot amortise the fixed cost within the horizon.
        let a = p.assess(100_000, 1_000, 99_000);
        assert!(!a.should_compact, "tiny reclaim should hold: {a:?}");
    }

    #[test]
    fn pricing_cliff_forces_compaction_when_crossing_below() {
        let mut p = EconomicPolicy::default();
        p.pricing_cliff_tokens = Some(200_000);
        // Hot just above the cliff, reclaim lands below it.
        let a = p.assess(210_000, 20_000, 190_000);
        assert!(a.cliff_triggered);
        assert!(a.should_compact);
    }

    #[test]
    fn engine_name_and_default_capabilities() {
        let engine = EconomicEngine::default();
        assert_eq!(engine.name(), ECONOMIC_ENGINE_NAME);
        let caps = engine.capabilities();
        assert!(!caps.destructive_replace);
    }

    fn cb(
        id: &str,
        state: BlockState,
        size: u64,
        source: u64,
        active: bool,
    ) -> wf_types::message::CompressionBlock {
        wf_types::message::CompressionBlock {
            block_id: id.to_string(),
            state,
            topic: String::new(),
            summary_message_id: String::new(),
            spans: Vec::new(),
            merged_blocks: Vec::new(),
            size_tokens: size,
            source_tokens: source,
            repress_count: 0,
            active,
            created_at: 0,
            compressed_at: None,
        }
    }

    #[test]
    fn derive_estimates_calibrates_ratio_from_compressed_blocks() {
        let p = EconomicPolicy::default();
        let state = CompactionState {
            blocks: vec![
                cb("a", BlockState::Compressed, 200, 4_000, true),
                cb("b", BlockState::Compressed, 100, 2_000, true),
            ],
            ..Default::default()
        };
        let est = p.derive_estimates(&state);
        // (200+100) / (4000+2000) = 0.05 retention.
        assert!((est.summary_ratio - 0.05).abs() < 1e-9, "{est:?}");
        // avg summary size (200+100)/2 = 150 -> clamped up to the 300 floor.
        assert!((est.compact_out_tokens - 300.0).abs() < 1e-9, "{est:?}");
    }

    #[test]
    fn derive_estimates_falls_back_without_enough_samples() {
        let mut p = EconomicPolicy::default();
        p.min_calibration_samples = 5;
        let state = CompactionState {
            blocks: vec![cb("a", BlockState::Compressed, 200, 4_000, true)],
            ..Default::default()
        };
        let est = p.derive_estimates(&state);
        assert!((est.summary_ratio - p.summary_ratio).abs() < 1e-9);
        assert!((est.compact_out_tokens - p.compact_out_tokens).abs() < 1e-9);
    }

    #[test]
    fn active_fraction_scales_hysteresis() {
        let p = EconomicPolicy::default();
        // 900 raw + 100 compressed active -> active fraction 0.9.
        let state = CompactionState {
            blocks: vec![
                cb("raw", BlockState::Raw, 900, 0, true),
                cb("cmp", BlockState::Compressed, 100, 2_000, true),
            ],
            ..Default::default()
        };
        let a = p.assess_with_state(&state, 500_000, 200_000, 300_000);
        // 1 + (2.0 - 1) * 0.9 = 1.9
        assert!((a.hysteresis_used - 1.9).abs() < 1e-9, "{a:?}");
        // Full-prior assess uses the full 2.0 hysteresis.
        let b = p.assess(500_000, 200_000, 300_000);
        assert!((b.hysteresis_used - 2.0).abs() < 1e-9);
    }

    #[test]
    fn cliff_headroom_preempts_before_price_doubles() {
        let mut p = EconomicPolicy::default();
        p.pricing_cliff_tokens = Some(200_000);
        p.cliff_headroom_ratio = 0.1; // trigger below 180k already
                                      // hot 185k is within headroom of the 200k cliff; reclaim lands at 165k.
        let a = p.assess(185_000, 20_000, 165_000);
        assert!(a.cliff_triggered, "{a:?}");
        assert!(a.should_compact);
        // With no headroom the same hot size does not preempt.
        let mut strict = EconomicPolicy::default();
        strict.pricing_cliff_tokens = Some(200_000);
        let b = strict.assess(185_000, 20_000, 165_000);
        assert!(!b.cliff_triggered);
    }

    #[test]
    fn uniform_price_scaling_preserves_verdict() {
        // Decisions are expressed in cache-equivalent tokens, so scaling
        // every rate by one factor must not change any verdict.
        let cases: [(u64, u64, u64); 4] = [
            (800_000, 400_000, 400_000),
            (100_000, 1_000, 99_000),
            (210_000, 20_000, 190_000),
            (256_000, 60_000, 196_000),
        ];
        let base = EconomicPolicy {
            price_rates: [10.0, 1.0, 50.0],
            ..EconomicPolicy::default()
        };
        for scale in [0.1, 10.0, 100.0] {
            let scaled = EconomicPolicy {
                price_rates: [
                    base.price_rates[0] * scale,
                    base.price_rates[1] * scale,
                    base.price_rates[2] * scale,
                ],
                ..EconomicPolicy::default()
            };
            for (hot, freable, suffix) in cases {
                assert_eq!(
                    base.assess(hot, freable, suffix).should_compact,
                    scaled.assess(hot, freable, suffix).should_compact,
                    "scale {scale} changed verdict for hot={hot} freable={freable}"
                );
            }
        }
    }

    #[test]
    fn margin_grows_monotonically_with_freable() {
        // A larger reclaim at the same hot size is strictly more
        // attractive: benefit rises while the suffix-rewrite part of the
        // fixed cost falls. The verdict flips at most once.
        let p = EconomicPolicy {
            price_rates: [10.0, 1.0, 50.0],
            ..EconomicPolicy::default()
        };
        let hot = 300_000u64;
        let mut previous_margin = f64::NEG_INFINITY;
        let mut flipped = false;
        let mut was_compact = false;
        for freable in (10_000..=200_000).step_by(10_000) {
            let a = p.assess(hot, freable, hot - freable);
            let margin = a.benefit - a.cost;
            assert!(
                margin >= previous_margin - 1e-9,
                "margin shrank at freable={freable}: {margin} < {previous_margin}"
            );
            if was_compact {
                assert!(
                    a.should_compact,
                    "verdict flipped back at freable={freable}"
                );
            }
            if a.should_compact && !was_compact && freable > 10_000 {
                flipped = true;
            }
            was_compact = a.should_compact;
            previous_margin = margin;
        }
        assert!(
            flipped,
            "case should cross the verdict boundary inside the range"
        );
    }

    #[test]
    fn relative_price_ratios_drive_the_verdict_not_the_level() {
        // A card whose cached reads are fifty times cheaper than uncached
        // inputs makes every compaction and suffix rewrite far more
        // expensive in cache-equivalent tokens, so the same reclaim that
        // pays on the standard card holds here.
        let standard = EconomicPolicy {
            price_rates: [10.0, 1.0, 50.0],
            ..EconomicPolicy::default()
        };
        let deep_discount = EconomicPolicy {
            price_rates: [0.15, 0.003, 0.6],
            ..EconomicPolicy::default()
        };
        let (hot, freable, suffix) = (800_000, 400_000, 400_000);
        assert!(standard.assess(hot, freable, suffix).should_compact);
        assert!(!deep_discount.assess(hot, freable, suffix).should_compact);
    }

    #[test]
    fn cliff_requires_landing_below_the_cliff() {
        let mut p = EconomicPolicy::default();
        p.pricing_cliff_tokens = Some(200_000);
        // Above the cliff but the reclaim is too small to land below it.
        let a = p.assess(300_000, 20_000, 280_000);
        assert!(!a.cliff_triggered);
        // Below the cliff entirely: nothing to recover.
        let b = p.assess(150_000, 20_000, 130_000);
        assert!(!b.cliff_triggered);
        // Straddling the cliff with a reclaim that lands below triggers.
        let c = p.assess(205_000, 20_000, 185_000);
        assert!(c.cliff_triggered);
        assert!(c.should_compact);
    }

    #[test]
    fn flat_rates_make_rewrite_free_in_cache_equivalents() {
        // With every rate equal there is no cache discount to lose, so
        // the fixed cost collapses to input plus output terms and a
        // large reclaim pays back quickly.
        let flat = EconomicPolicy {
            price_rates: [1.0, 1.0, 1.0],
            cache_write_multiplier: 1.0,
            ..EconomicPolicy::default()
        };
        let a = flat.assess(200_000, 100_000, 100_000);
        assert!((a.fixed_cost - (200_000.0 + a.compact_out_used)).abs() < 1e-9);
        assert!(a.should_compact);
    }

    #[test]
    fn net_assessment_prices_the_reclaim_as_given() {
        // The net form takes the reclaim at face value (no second
        // retention-ratio shrink) and reports the caller-supplied
        // expected summary size as the output actually used.
        let standard = EconomicPolicy {
            price_rates: [10.0, 1.0, 50.0],
            ..EconomicPolicy::default()
        };
        let deep_discount = EconomicPolicy {
            price_rates: [0.15, 0.003, 0.6],
            ..EconomicPolicy::default()
        };
        let state = CompactionState::default();
        let (hot, net, suffix) = (172_100, 110_400, 80_000);
        let a = standard.assess_net_with_state(&state, hot, net, suffix, Some(9_600.0));
        assert_eq!(a.net_saved_tokens, net as f64);
        assert_eq!(a.compact_out_used, 9_600.0);
        assert!(a.should_compact, "{a:?}");
        let b = deep_discount.assess_net_with_state(&state, hot, net, suffix, Some(9_600.0));
        assert!(!b.should_compact, "{b:?}");
        assert!(b.benefit < b.cost);
    }

    #[test]
    fn rework_probability_shrinks_with_longer_reuse_horizon() {
        // A shorter horizon means reclaimed content is needed again sooner, so
        // the expected rework cost (probability times one round trip) is higher.
        let mut short = EconomicPolicy::default();
        short.reuse_tau_steps = 4.0;
        let mut long = EconomicPolicy::default();
        long.reuse_tau_steps = 40.0;
        let state = CompactionState::default();
        let (hot, net, suffix) = (200_000u64, 60_000u64, 140_000u64);
        let a = short.assess_net_with_state(&state, hot, net, suffix, Some(1_000.0));
        let b = long.assess_net_with_state(&state, hot, net, suffix, Some(1_000.0));
        assert!(
            a.expected_rework_cost > b.expected_rework_cost,
            "shorter tau must raise expected rework cost: {} vs {}",
            a.expected_rework_cost,
            b.expected_rework_cost
        );
        assert!(a.rework_prob_used > b.rework_prob_used);
    }
}
