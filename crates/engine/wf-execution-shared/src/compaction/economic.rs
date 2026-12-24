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
use wf_types::message::SeqRange;

use super::decision::{decide_compaction, CompactionDecision};
use super::engine::{
    CompactionCall, CompactionEngine, CompactionEngineResult, CompactionOutcome,
    EngineCapabilities, ManualRequest, ProgressSink, ViewPlan,
};
use super::plan::{build_plan, stateless_plan_for_estimate};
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
    /// Expected probability that a reclaimed block is read back later.
    pub offload_q: f64,
    /// Minimum number of future calls a saving is amortised over.
    pub min_payback_calls: u64,
    /// Multiple of the reuse horizon used to derive payback calls.
    pub payback_tau_mult: f64,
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
    /// Payback calls the saving is amortised over.
    pub payback_calls: u64,
    /// Amortised benefit (`net_saved_tokens * payback_calls`).
    pub benefit: f64,
    /// Gated cost (`lambda * (fixed + expected_rework) * hysteresis`).
    pub cost: f64,
    /// Whether the verdict was forced by a pricing cliff.
    pub cliff_triggered: bool,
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
                if let (Some(a), Some(b), Some(c)) = (
                    rates[0].as_f64(),
                    rates[1].as_f64(),
                    rates[2].as_f64(),
                ) {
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
        policy
    }

    /// Cache-equivalent cost of one compaction turn plus the suffix rewrite that
    /// invalidating an early prefix forces on every kept message after it.
    pub fn fixed_compaction_cost(&self, input_after: f64, compact_out: f64, suffix_rewrite: f64) -> f64 {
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

    /// Assess whether compacting `freable_tokens` out of `hot_tokens` pays off.
    ///
    /// `suffix_tokens` is the retained size after the reclaim (kept messages
    /// whose cache prefix the compaction invalidates). The verdict requires the
    /// amortised benefit to cover the conservatism-gated cost; a configured
    /// pricing cliff that the reclaim crosses forces a positive verdict.
    pub fn assess(&self, hot_tokens: u64, freable_tokens: u64, suffix_tokens: u64) -> EconomicAssessment {
        let freable = freable_tokens as f64;
        let net_saved_tokens = (freable * (1.0 - self.summary_ratio)).max(0.0);
        let fixed_cost = self.fixed_compaction_cost(
            hot_tokens as f64,
            self.compact_out_tokens,
            suffix_tokens as f64,
        );
        let rework = self.rework_cost(hot_tokens as f64, DEFAULT_RELOAD_SLICE_TOKENS);
        let expected_rework_cost = self.offload_q * rework;
        let payback_calls = self
            .min_payback_calls
            .max((self.payback_tau_mult * self.reuse_tau_steps).round() as u64);
        let benefit = net_saved_tokens * payback_calls as f64;
        let cost = self.lambda * (fixed_cost + expected_rework_cost) * self.active_work_hysteresis;

        let mut cliff_triggered = false;
        let mut should_compact = net_saved_tokens > 0.0 && benefit >= cost;
        if let Some(cliff) = self.pricing_cliff_tokens {
            let crosses_below =
                hot_tokens > cliff && hot_tokens.saturating_sub(freable_tokens) <= cliff;
            if crosses_below && net_saved_tokens > 0.0 {
                cliff_triggered = true;
                should_compact = true;
            }
        }

        EconomicAssessment {
            should_compact,
            net_saved_tokens,
            fixed_cost,
            expected_rework_cost,
            payback_calls,
            benefit,
            cost,
            cliff_triggered,
        }
    }
}

/// Expected-value compaction engine. Physical hard-window safety is preserved;
/// the economic gate only trims non-urgent compactions that do not pay back.
#[derive(Debug, Clone, Default)]
pub struct EconomicEngine {
    policy: EconomicPolicy,
}

impl EconomicEngine {
    pub fn new(policy: EconomicPolicy) -> Self {
        Self { policy }
    }

    pub fn policy(&self) -> &EconomicPolicy {
        &self.policy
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

    /// Economic gate for the non-urgent band. Returns whether compaction pays.
    fn deserves_compaction(&self, call: &CompactionCall<'_>, freable_tokens: u64) -> bool {
        if freable_tokens == 0 {
            return false;
        }
        let suffix_tokens = call.hot_tokens.saturating_sub(freable_tokens);
        self.policy
            .assess(call.hot_tokens, freable_tokens, suffix_tokens)
            .should_compact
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

    async fn compact_if_needed(
        &self,
        call: &CompactionCall<'_>,
        progress: &dyn ProgressSink,
    ) -> CompactionEngineResult<Option<CompactionOutcome>> {
        progress.report("decide", 0.0);
        let decision = decide_compaction(call.hot_tokens, call.state, call.limits);
        let CompactionDecision::Compact { aggressive } = decision else {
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
        if !aggressive && !self.deserves_compaction(call, plan.freed_tokens) {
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
}
