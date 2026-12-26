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
//! Reclaim is priced in two pools: finished work (older blocks, rework priced
//! by the observed archive-miss rate and amortised over the stable baseline
//! horizon) and active work (recent blocks, rework priced by per-block
//! age-decayed reuse probability and amortised over the active horizon). The
//! decision needs both a current-period rent check and a forward payback check
//! per pool; a pricing-cliff rescue prices the increment of staying below the
//! cliff independently.

use async_trait::async_trait;
use wf_types::message::{BlockState, CompactionState};

use super::budget::{resolve_compaction_thresholds, RECENT_RAW_TURNS_DEFAULT};
use super::decision::{decide_compaction, CompactionDecision};
use super::engine::{
    CompactionCall, CompactionEngine, CompactionEngineResult, CompactionOutcome,
    EngineCapabilities, ManualRequest, ProgressSink, ViewPlan,
};
use super::estimator::{
    ReuseEstimator, INIT_COMPACT_OUT_TOKENS, INIT_OFFLOAD_ALPHA, INIT_OFFLOAD_BETA, INIT_REUSE_TAU,
    INIT_STEP_TOKENS, INIT_SUMMARY_RATIO, READ_HARD_CAP_TOKENS,
};
use super::plan::{build_plan, stateless_plan_for_estimate, CompactionPlan};
use super::strategy::{compaction_strategy_name, is_single_summary_strategy};

/// Engine name used in `compaction.engine` configuration.
pub const ECONOMIC_ENGINE_NAME: &str = "economic";

/// Default reload slice used to estimate one re-read round trip when no
/// per-block breakdown is available.
const DEFAULT_RELOAD_SLICE_TOKENS: f64 = 1_000.0;
/// Tool-call input overhead of one re-read round trip.
const ROUNDTRIP_IN_TOKENS: f64 = 400.0;
/// Tool-call output plus reasoning overhead of one re-read round trip.
const ROUNDTRIP_OUT_TOKENS: f64 = 350.0;
/// Default retention when an existing summary is re-compressed.
const REPRESS_EXPECTED_RATIO: f64 = 0.40;
/// Default multiplier applied to input price past a pricing cliff.
const DEFAULT_CLIFF_MULTIPLIER: f64 = 2.0;
/// Default upper bound on the forward payback window.
const DEFAULT_MAX_PAYBACK_CALLS: u64 = 60;
/// Unified expected-summary lower clamp in tokens.
const SUMMARY_TOKENS_MIN: f64 = 300.0;
/// Unified expected-summary upper clamp in tokens.
const SUMMARY_TOKENS_MAX: f64 = 4_500.0;
/// EWMA rate for per-conversation ratio calibration.
const CALIBRATION_EWMA_ALPHA: f64 = 0.30;
/// Padding added to user-turn and step-size debounce thresholds, in tokens.
const USER_TURN_PADDING_TOKENS: f64 = 400.0;

/// One reclaimed block that contributes to the per-block rework estimate.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RemovedBlock {
    tokens: u64,
    steps_ago: f64,
    active: bool,
}

/// Input sample passed to an installed rent-cost callback.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RentSample<'a> {
    /// `done` for finished-work blocks, `active` for recent work.
    pub pool: &'a str,
    /// Hot-view token size at the decision point.
    pub hot_tokens: u64,
    /// Net reclaimed tokens attributed to the pool for this plan.
    pub saved_tokens: f64,
    /// Model context window in tokens.
    pub window_tokens: u64,
}

type RentCostFn = std::sync::Arc<dyn for<'a> Fn(RentSample<'a>) -> f64 + Send + Sync>;

struct RentCostHook(RentCostFn);

impl std::fmt::Debug for RentCostHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RentCostHook(<callback>)")
    }
}

impl Clone for RentCostHook {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

/// Urgent braking-valve verdict for one settlement.
#[derive(Debug, Clone, Copy)]
struct UrgentDecision {
    margin: f64,
    needed_relief: u64,
}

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
    /// cliff is priced by the cliff increment.
    pub pricing_cliff_tokens: Option<u64>,
    /// Multiplier applied to input price past the cliff.
    pub pricing_cliff_multiplier: f64,
    /// Conservatism multiplier on the compaction cost (higher = wait longer).
    pub lambda: f64,
    /// Extra multiplier on active-work compaction cost so recent working
    /// memory is not reclaimed on marginal savings.
    pub active_work_hysteresis: f64,
    /// Reuse horizon in steps: how many future turns a reclaimed token is
    /// expected to keep saving.
    pub reuse_tau_steps: f64,
    /// Fraction of removed tokens retained by the summary.
    pub summary_ratio: f64,
    /// Expected summary output size in tokens.
    pub compact_out_tokens: f64,
    /// Expected retention of a repeat compression relative to the previous
    /// summary.
    pub repress_ratio: f64,
    /// Expected step size in tokens used when no online step statistic exists.
    pub expected_step_tokens: f64,
    /// Ingest offload re-read prior, shared with tool-output distillation.
    /// The compaction gate prices finished-work rework with the observed
    /// archive-miss rate and active rework with age-decayed reuse probability;
    /// this value stays as the ingest-side prior.
    pub offload_q: f64,
    /// Minimum number of future calls a saving is amortised over.
    pub min_payback_calls: u64,
    /// Maximum number of future calls a saving is amortised over, bounding
    /// how optimistic a long reuse horizon can become.
    pub max_payback_calls: u64,
    /// Multiple of the reuse horizon used to derive payback calls.
    pub payback_tau_mult: f64,
    /// Preemptive cliff headroom ratio: when the hot size sits within this
    /// fraction below the cliff and the reclaim lands under it, compaction is
    /// evaluated before the price actually doubles.
    pub cliff_headroom_ratio: f64,
    /// Minimum compressed-block samples before calibrated ratios replace the
    /// priors.
    pub min_calibration_samples: u32,
    /// Whether the braking-margin physical valve may trigger an urgent
    /// compaction below the hard line. Defaults on; turn off for A/B runs
    /// that need the pure economic gate.
    pub braking_valve: bool,
}

impl Default for EconomicPolicy {
    fn default() -> Self {
        Self {
            // Neutral mid-tier reference price; hosts should pass real rates.
            price_rates: [3.0, 0.3, 15.0],
            cache_write_multiplier: 1.0,
            pricing_cliff_tokens: None,
            pricing_cliff_multiplier: DEFAULT_CLIFF_MULTIPLIER,
            lambda: 1.0,
            active_work_hysteresis: 2.0,
            reuse_tau_steps: INIT_REUSE_TAU,
            summary_ratio: INIT_SUMMARY_RATIO,
            compact_out_tokens: INIT_COMPACT_OUT_TOKENS,
            repress_ratio: REPRESS_EXPECTED_RATIO,
            expected_step_tokens: INIT_STEP_TOKENS,
            offload_q: INIT_OFFLOAD_ALPHA / (INIT_OFFLOAD_ALPHA + INIT_OFFLOAD_BETA),
            min_payback_calls: 20,
            max_payback_calls: DEFAULT_MAX_PAYBACK_CALLS,
            payback_tau_mult: 3.0,
            cliff_headroom_ratio: 0.0,
            min_calibration_samples: 2,
            braking_valve: true,
        }
    }
}

/// Model-default price card resolved from a model id: price rates, lambda and
/// an optional pricing cliff. Mirrors the reference implementation's model
/// catalog so a config naming a model gets sane defaults before explicit
/// overrides apply.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelDefaults {
    pub price_rates: [f64; 3],
    pub lambda: f64,
    pub pricing_cliff_tokens: Option<u64>,
}

/// Normalize a model id: lower-case, drop a provider prefix and a trailing
/// context-window tag or date snapshot suffix.
pub fn normalize_model_id(model: &str) -> String {
    let trimmed = model.trim().to_lowercase();
    let without_provider = trimmed.rsplit('/').next().unwrap_or(&trimmed);
    let without_window = without_provider
        .split(':')
        .next()
        .unwrap_or(without_provider);
    without_window
        .split(['-', '_', ' '])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn is_date_snapshot(part: &str) -> bool {
    part.len() == 8 && part.chars().all(|c| c.is_ascii_digit())
}

/// Resolve built-in defaults for a model id. Unknown models return `None`, so
/// the policy keeps its own defaults.
pub fn resolve_model_defaults(model: &str) -> Option<ModelDefaults> {
    let normalized = normalize_model_id(model);
    let parts: Vec<&str> = normalized
        .split('-')
        .filter(|part| !part.is_empty() && !is_date_snapshot(part))
        .collect();
    let has = |needle: &str| parts.contains(&needle);
    if has("deepseek") {
        let lambda = if has("flash") { 2.0 } else { 1.0 };
        return Some(ModelDefaults {
            price_rates: [0.15, 0.003, 0.6],
            lambda,
            pricing_cliff_tokens: None,
        });
    }
    if has("gemini") && parts.iter().any(|part| part.starts_with("2.5")) && has("pro") {
        return Some(ModelDefaults {
            price_rates: [1.25, 0.125, 10.0],
            lambda: 1.0,
            pricing_cliff_tokens: Some(200_000),
        });
    }
    if has("claude") || has("anthropic") {
        return Some(ModelDefaults {
            price_rates: [3.0, 0.3, 15.0],
            lambda: 1.0,
            pricing_cliff_tokens: None,
        });
    }
    if has("gpt") && has("mini") {
        return Some(ModelDefaults {
            price_rates: [0.4, 0.1, 1.6],
            lambda: 1.0,
            pricing_cliff_tokens: None,
        });
    }
    if has("gpt") {
        return Some(ModelDefaults {
            price_rates: [2.5, 1.25, 10.0],
            lambda: 1.0,
            pricing_cliff_tokens: None,
        });
    }
    None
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
    /// Active-pool re-read probability used for audit.
    pub rework_prob_used: f64,
    /// Finished-work archive miss rate used for audit.
    pub miss_rate_used: f64,
    /// Payback calls the saving is amortised over (primary pool).
    pub payback_calls: u64,
    /// Amortised benefit across both pools.
    pub benefit: f64,
    /// Gated cost across both pools.
    pub cost: f64,
    /// Net saving attributed to finished-work blocks.
    pub done_net_saved: f64,
    /// Net saving attributed to active-work blocks.
    pub active_net_saved: f64,
    /// Gated cost attributed to finished-work blocks.
    pub done_cost: f64,
    /// Gated cost attributed to active-work blocks.
    pub active_cost: f64,
    /// Accumulated current-period rent for finished work at decision time.
    pub rent_done: f64,
    /// Accumulated current-period rent for active work at decision time.
    pub rent_active: f64,
    /// Incremental cliff benefit estimate (zero without a configured cliff).
    pub cliff_benefit: f64,
    /// Whether the verdict was triggered by a pricing cliff.
    pub cliff_triggered: bool,
    /// Summary retention ratio actually used (calibrated when available).
    pub summary_ratio_used: f64,
    /// Summary output size actually used.
    pub compact_out_used: f64,
    /// Hysteresis multiplier actually applied to the active pool.
    pub hysteresis_used: f64,
    /// Number of summary-chain calls priced by the fixed cost.
    pub call_count: u32,
    /// Whether the braking-margin physical valve triggered this assessment.
    pub urgent_triggered: bool,
    /// Whether the urgent plan had to relax the protected recent tail.
    pub urgent_relaxed_tail: bool,
    /// Braking margin in tokens considered by the urgent valve (zero when
    /// the valve did not run).
    pub braking_margin_used: f64,
}

/// Per-conversation estimates calibrated from the live compaction state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectiveEstimates {
    /// Summary retention ratio (kept tokens / removed tokens).
    pub summary_ratio: f64,
    /// Summary output size in tokens.
    pub compact_out_tokens: f64,
    /// Repeat-compression retention ratio relative to the previous summary.
    pub repress_ratio: f64,
    /// Fraction of reclaimable tokens that are active raw work.
    pub active_fraction: f64,
}

/// Reclaimed blocks and pool split for one concrete plan.
struct GateInputs {
    done_net: f64,
    active_net: f64,
    suffix_rewrite: u64,
    expected_summary: f64,
    call_count: u32,
    removed_blocks: Vec<RemovedBlock>,
}

/// Runtime snapshot read before pricing one plan.
#[derive(Debug, Clone, Copy)]
struct RuntimeSnapshot {
    tau: f64,
    base_tau: f64,
    miss_rate: f64,
    fold_ratio: f64,
    step_mean: f64,
    rent_done: f64,
    rent_active: f64,
    cooldown: bool,
}

/// Mutable online state kept behind one lock: estimator bank, rent accruals,
/// recent-version watermark for rent deduplication and the post-compaction
/// cooldown flag.
#[derive(Debug, Default)]
struct EconomicRuntime {
    estimator: ReuseEstimator,
    rent_done: f64,
    rent_active: f64,
    last_rent_version: Option<u64>,
    cooldown: bool,
    last_urgent_headroom: Option<u64>,
}

/// Parameters shared by every pricing path.
struct PricingInputs<'a> {
    hot_tokens: u64,
    done_net: f64,
    active_net: f64,
    suffix_tokens: u64,
    summary_ratio: f64,
    compact_out_tokens: f64,
    hysteresis: f64,
    call_count: u32,
    tau: f64,
    base_tau: f64,
    miss_rate: f64,
    active_removed: &'a [RemovedBlock],
    rent_done: f64,
    rent_active: f64,
    step_mean: f64,
}

impl EconomicPolicy {
    /// Parse overrides from a JSON object. Unknown or ill-typed fields keep the
    /// default; out-of-range values are clamped to keep the model sane. An
    /// optional `model` string seeds the model catalog defaults before explicit
    /// fields override them.
    pub fn from_config(config: &serde_json::Value) -> Self {
        let mut policy = Self::default();
        let Some(obj) = config.as_object() else {
            return policy;
        };
        if let Some(model) = obj.get("model").and_then(|v| v.as_str()) {
            if let Some(defaults) = resolve_model_defaults(model) {
                policy.price_rates = defaults.price_rates;
                policy.lambda = defaults.lambda;
                if defaults.pricing_cliff_tokens.is_some() {
                    policy.pricing_cliff_tokens = defaults.pricing_cliff_tokens;
                }
            }
        }
        if let Some(rates) = obj.get("price_rates").and_then(|v| v.as_array()) {
            if rates.len() == 3 {
                if let (Some(a), Some(b), Some(c)) =
                    (rates[0].as_f64(), rates[1].as_f64(), rates[2].as_f64())
                {
                    if a >= b && b > 0.0 && c >= 0.0 {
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
        if let Some(v) = obj.get("pricing_cliff_multiplier").and_then(|v| v.as_f64()) {
            if v >= 1.0 {
                policy.pricing_cliff_multiplier = v;
            }
        }
        if let Some(v) = obj.get("lambda").and_then(|v| v.as_f64()) {
            if v > 0.0 {
                policy.lambda = v;
            }
        }
        if let Some(v) = obj.get("active_work_hysteresis").and_then(|v| v.as_f64()) {
            if v >= 1.0 {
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
        if let Some(v) = obj.get("repress_ratio").and_then(|v| v.as_f64()) {
            if (0.0..1.0).contains(&v) {
                policy.repress_ratio = v;
            }
        }
        if let Some(v) = obj.get("expected_step_tokens").and_then(|v| v.as_f64()) {
            if v > 0.0 {
                policy.expected_step_tokens = v;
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
        if let Some(v) = obj.get("max_payback_calls").and_then(|v| v.as_u64()) {
            if v > 0 {
                policy.max_payback_calls = v;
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
        if let Some(v) = obj.get("braking_valve").and_then(|v| v.as_bool()) {
            policy.braking_valve = v;
        }
        policy
    }

    /// Cache-equivalent cost of one compaction turn plus the suffix rewrite
    /// that invalidating an early prefix forces on every kept message after it.
    pub fn fixed_compaction_cost(
        &self,
        input_after: f64,
        compact_out: f64,
        suffix_rewrite: f64,
    ) -> f64 {
        self.fixed_compaction_cost_calls(input_after, compact_out, suffix_rewrite, 1)
    }

    /// Fixed compaction cost across `call_count` summary-chain calls. Each
    /// call re-reads the hot context (input term), while summary output and
    /// prefix rewrite are counted once for the whole plan.
    pub fn fixed_compaction_cost_calls(
        &self,
        input_after: f64,
        compact_out: f64,
        suffix_rewrite: f64,
        call_count: u32,
    ) -> f64 {
        let [r_in, r_cached, r_out] = self.price_rates;
        let r_c = r_cached.max(1e-9);
        let k_out = r_out / r_c;
        let k_rewrite = ((r_in * self.cache_write_multiplier - r_cached) / r_c).max(0.0);
        let calls = call_count.max(1) as f64;
        (calls * input_after.max(0.0)
            + k_out * compact_out.max(0.0)
            + k_rewrite * suffix_rewrite.max(0.0))
        .max(1.0)
    }

    fn rewrite_ratios(&self) -> (f64, f64) {
        let [r_in, r_cached, r_out] = self.price_rates;
        let r_c = r_cached.max(1e-9);
        let k_out = r_out / r_c;
        let k_in = (r_in * self.cache_write_multiplier) / r_c;
        let k_rewrite = (k_in - 1.0).max(0.0);
        (k_out, k_rewrite)
    }

    /// Cache-equivalent reload ratio for uncached reload input.
    fn reload_input_ratio(&self) -> f64 {
        let [r_in, r_cached, _] = self.price_rates;
        (r_in * self.cache_write_multiplier) / r_cached.max(1e-9)
    }

    /// Cache-equivalent cost of one re-read round trip that reloads `item`
    /// tokens of reclaimed content, excluding the persistent base term.
    pub fn rework_cost(&self, latest: f64, item: f64) -> f64 {
        let (k_out, k_rewrite) = self.rewrite_ratios();
        let k_in = self.reload_input_ratio();
        (latest.max(0.0)
            + k_out * ROUNDTRIP_OUT_TOKENS
            + k_rewrite * ROUNDTRIP_IN_TOKENS
            + k_in * item.max(0.0))
        .max(1.0)
    }

    /// Persistent base cost of a rework turn (without the reload token term).
    fn rework_base_cost(&self, latest: f64) -> f64 {
        let (k_out, k_rewrite) = self.rewrite_ratios();
        (latest.max(0.0) + k_out * ROUNDTRIP_OUT_TOKENS + k_rewrite * ROUNDTRIP_IN_TOKENS).max(1.0)
    }

    /// Active-pool expected rework: per-block age-decayed reuse probability
    /// `q = exp(-stepsAgo / tau)`, summed with a saturating base term and a
    /// reload term scaled by the reload input ratio plus the horizon. When no
    /// per-block breakdown is available, falls back to the single-slice
    /// approximation with `exp(-1 / tau)` so the horizon still moves the
    /// estimate in the conservative direction.
    fn active_rework_cost(&self, post_hot: f64, removed: &[RemovedBlock], tau: f64) -> (f64, f64) {
        let tau = tau.max(1.0);
        let prob = (-1.0 / tau).exp();
        if removed.is_empty() {
            return (
                prob * self.rework_cost(post_hot, DEFAULT_RELOAD_SLICE_TOKENS),
                prob,
            );
        }
        let mut sum_q = 0.0f64;
        let mut sum_q_reload = 0.0f64;
        for block in removed {
            let q = (-block.steps_ago.max(1.0) / tau).exp().clamp(0.0, 1.0);
            let reload = (block.tokens as f64).min(READ_HARD_CAP_TOKENS);
            sum_q += q;
            sum_q_reload += q * reload;
        }
        let k_in = self.reload_input_ratio();
        let base = self.rework_base_cost(post_hot);
        let expected = sum_q.min(1.0) * base + (k_in + tau) * sum_q_reload;
        let avg_prob = if removed.is_empty() {
            prob
        } else {
            (sum_q / removed.len() as f64).clamp(0.0, 1.0)
        };
        (expected, avg_prob)
    }

    fn payback_calls_for(&self, tau: f64) -> u64 {
        let raw = (self.payback_tau_mult * tau.max(1.0)).round() as u64;
        let max = self.max_payback_calls.max(self.min_payback_calls);
        raw.max(self.min_payback_calls).min(max)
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
    /// hysteresis scaled by the active-work share.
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
        let inputs = PricingInputs {
            hot_tokens,
            done_net: 0.0,
            active_net: net_freable_tokens as f64,
            suffix_tokens: suffix_rewrite_tokens,
            summary_ratio: est.summary_ratio,
            compact_out_tokens: compact_out_override.unwrap_or(est.compact_out_tokens),
            hysteresis: hysteresis.max(1.0),
            call_count: 1,
            tau: self.reuse_tau_steps,
            base_tau: self.reuse_tau_steps,
            miss_rate: 0.0,
            active_removed: &[],
            rent_done: f64::INFINITY,
            rent_active: f64::INFINITY,
            step_mean: self.expected_step_tokens,
        };
        self.assess_core(&inputs)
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
        let inputs = PricingInputs {
            hot_tokens,
            done_net: 0.0,
            active_net: net_saved_tokens,
            suffix_tokens,
            summary_ratio,
            compact_out_tokens,
            hysteresis,
            call_count: 1,
            tau: self.reuse_tau_steps,
            base_tau: self.reuse_tau_steps,
            miss_rate: 0.0,
            active_removed: &[],
            rent_done: f64::INFINITY,
            rent_active: f64::INFINITY,
            step_mean: self.expected_step_tokens,
        };
        self.assess_core(&inputs)
    }

    fn assess_core(&self, inputs: &PricingInputs<'_>) -> EconomicAssessment {
        let total_net = (inputs.done_net.max(0.0) + inputs.active_net.max(0.0)).max(0.0);
        let active_share = if total_net > 0.0 {
            (inputs.active_net / total_net).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let done_share = 1.0 - active_share;
        let post_hot = (inputs.hot_tokens as f64 - total_net).max(0.0);

        let fixed_cost = self.fixed_compaction_cost_calls(
            inputs.hot_tokens as f64,
            inputs.compact_out_tokens,
            inputs.suffix_tokens as f64,
            inputs.call_count,
        );
        let (active_rework, active_prob) = if inputs.active_net > 0.0 {
            self.active_rework_cost(post_hot, inputs.active_removed, inputs.tau)
        } else {
            (0.0, 0.0)
        };
        let done_rework = if inputs.done_net > 0.0 && inputs.miss_rate > 0.0 {
            inputs.miss_rate * self.rework_cost(post_hot, DEFAULT_RELOAD_SLICE_TOKENS)
        } else {
            0.0
        };
        let expected_rework_cost = active_rework + done_rework;

        let active_payback = self.payback_calls_for(inputs.tau);
        let done_payback = self.payback_calls_for(inputs.base_tau);
        let benefit = inputs.active_net.max(0.0) * active_payback as f64
            + inputs.done_net.max(0.0) * done_payback as f64;

        let active_cost =
            self.lambda * (fixed_cost * active_share + active_rework) * inputs.hysteresis.max(1.0);
        let done_cost = self.lambda * (fixed_cost * done_share + done_rework);
        let cost = active_cost + done_cost;

        let rent_done_ok = inputs.done_net <= 0.0 || inputs.rent_done >= done_cost;
        let rent_active_ok = inputs.active_net <= 0.0 || inputs.rent_active >= active_cost;
        let base_due = total_net > 0.0 && benefit >= cost && rent_done_ok && rent_active_ok;

        let mut cliff_triggered = false;
        let mut cliff_benefit = 0.0;
        let mut cliff_rescue = false;
        if let Some(cliff) = self.pricing_cliff_tokens {
            let low = ((cliff as f64) * (1.0 - self.cliff_headroom_ratio)).floor() as u64;
            let near_or_above = inputs.hot_tokens >= low;
            let lands_below = post_hot <= cliff as f64;
            if near_or_above && lands_below && total_net > 0.0 {
                cliff_triggered = true;
                // Recovered headroom below the cliff survives for roughly
                // sub_cliff_saved / step_mean turns; every turn past the cliff
                // costs an extra (multiplier - 1) times the hot input in
                // cache-equivalent tokens.
                let sub_cliff_saved = ((cliff as f64 - post_hot).max(0.0)).min(total_net);
                let steps_below = sub_cliff_saved / inputs.step_mean.max(1.0);
                let multiplier_extra = (self.pricing_cliff_multiplier - 1.0).max(0.0);
                cliff_benefit = steps_below * inputs.hot_tokens as f64 * multiplier_extra;
                cliff_rescue = cliff_benefit >= cost;
            }
        }

        let should_compact = base_due || cliff_rescue;
        let payback_calls = if inputs.active_net > 0.0 {
            active_payback
        } else {
            done_payback
        };

        EconomicAssessment {
            should_compact,
            net_saved_tokens: total_net,
            fixed_cost,
            expected_rework_cost,
            rework_prob_used: active_prob,
            miss_rate_used: inputs.miss_rate,
            payback_calls,
            benefit,
            cost,
            done_net_saved: inputs.done_net.max(0.0),
            active_net_saved: inputs.active_net.max(0.0),
            done_cost,
            active_cost,
            rent_done: if inputs.rent_done.is_finite() {
                inputs.rent_done
            } else {
                0.0
            },
            rent_active: if inputs.rent_active.is_finite() {
                inputs.rent_active
            } else {
                0.0
            },
            cliff_benefit,
            cliff_triggered,
            summary_ratio_used: inputs.summary_ratio,
            compact_out_used: inputs.compact_out_tokens,
            hysteresis_used: inputs.hysteresis,
            call_count: inputs.call_count.max(1),
            urgent_triggered: false,
            urgent_relaxed_tail: false,
            braking_margin_used: 0.0,
        }
    }

    /// Derive per-conversation estimates from the live compaction state. The
    /// summary retention ratio and summary output size follow an EWMA over
    /// already-compressed blocks once `min_calibration_samples` are observed;
    /// the active raw-work token share is reported for audit.
    pub fn derive_estimates(&self, state: &CompactionState) -> EffectiveEstimates {
        let mut ratio_ewma = self.summary_ratio;
        let mut out_ewma = self.compact_out_tokens;
        let mut samples = 0u32;
        let mut active_raw_tokens = 0u64;
        let mut active_tokens = 0u64;
        for block in &state.blocks {
            if !block.active {
                continue;
            }
            active_tokens += block.size_tokens;
            if block.state == BlockState::Compressed && block.source_tokens > 0 {
                let sample_ratio =
                    (block.size_tokens as f64 / block.source_tokens as f64).clamp(0.03, 0.35);
                ratio_ewma = CALIBRATION_EWMA_ALPHA * sample_ratio
                    + (1.0 - CALIBRATION_EWMA_ALPHA) * ratio_ewma;
                let sample_out =
                    (block.size_tokens as f64).clamp(SUMMARY_TOKENS_MIN, SUMMARY_TOKENS_MAX);
                out_ewma =
                    CALIBRATION_EWMA_ALPHA * sample_out + (1.0 - CALIBRATION_EWMA_ALPHA) * out_ewma;
                samples += 1;
            } else if block.state == BlockState::Raw {
                active_raw_tokens += block.size_tokens;
            }
        }
        let mut summary_ratio = self.summary_ratio;
        let mut compact_out_tokens = self.compact_out_tokens;
        if samples >= self.min_calibration_samples && samples > 0 {
            summary_ratio = ratio_ewma.clamp(0.03, 0.35);
            compact_out_tokens = out_ewma.clamp(SUMMARY_TOKENS_MIN, SUMMARY_TOKENS_MAX);
        }
        let active_fraction = if active_tokens > 0 {
            (active_raw_tokens as f64 / active_tokens as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };
        EffectiveEstimates {
            summary_ratio,
            compact_out_tokens,
            repress_ratio: self.repress_ratio.clamp(0.15, 0.70),
            active_fraction,
        }
    }
}

/// Expected-value compaction engine. Physical hard-window safety is preserved;
/// the economic gate only trims non-urgent compactions that do not pay back.
#[derive(Debug, Clone)]
pub struct EconomicEngine {
    policy: EconomicPolicy,
    /// Most recent gate assessment, kept for audit and offline evaluation.
    /// Bounded to one entry by construction: shadow and calibration
    /// consumers read it after each settlement instead of accumulating a
    /// history inside the engine.
    last_assessment: std::sync::Arc<std::sync::Mutex<Option<EconomicAssessment>>>,
    /// Online runtime state: estimator bank, rent accruals and cooldown.
    runtime: std::sync::Arc<std::sync::Mutex<EconomicRuntime>>,
    /// Optional host cost callback converting a pool's net reclaim into the
    /// local-latency/memory equivalent rent accrued for the period.
    rent_cost: Option<RentCostHook>,
}

impl Default for EconomicEngine {
    fn default() -> Self {
        Self::new(EconomicPolicy::default())
    }
}

impl EconomicEngine {
    pub fn new(policy: EconomicPolicy) -> Self {
        let estimator = ReuseEstimator::from_prior(policy.reuse_tau_steps, policy.offload_q);
        Self {
            policy,
            last_assessment: std::sync::Arc::default(),
            runtime: std::sync::Arc::new(std::sync::Mutex::new(EconomicRuntime {
                estimator,
                rent_done: 0.0,
                rent_active: 0.0,
                last_rent_version: None,
                cooldown: false,
                last_urgent_headroom: None,
            })),
            rent_cost: None,
        }
    }

    /// Install a host callback that maps a pool's per-step net reclaim into
    /// equivalent rent, for example discounting it by local latency or memory
    /// cost. Non-finite or negative callback results fall back to the raw
    /// net reclaim so an invalid callback cannot stall the gate.
    pub fn with_rent_cost<F>(mut self, callback: F) -> Self
    where
        F: for<'a> Fn(RentSample<'a>) -> f64 + Send + Sync + 'static,
    {
        self.rent_cost = Some(RentCostHook(std::sync::Arc::new(callback)));
        self
    }

    fn rent_for(&self, pool: &str, saved_tokens: f64, hot_tokens: u64, window_tokens: u64) -> f64 {
        let saved = saved_tokens.max(0.0);
        let Some(hook) = self.rent_cost.as_ref() else {
            return saved;
        };
        let value = (hook.0)(RentSample {
            pool,
            hot_tokens,
            saved_tokens: saved,
            window_tokens,
        });
        if value.is_finite() && value >= 0.0 {
            value
        } else {
            saved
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
        match self.runtime.lock() {
            Ok(runtime) => (runtime.estimator.tau(), runtime.estimator.offload_q()),
            Err(_) => (self.policy.reuse_tau_steps, self.policy.offload_q),
        }
    }

    /// Feed one observed reuse distance (steps back a compacted block was read
    /// again) so the reuse horizon adapts online. No-op on a poisoned lock.
    pub fn feed_reuse(&self, distance_steps: f64) {
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.estimator.observe_reuse(distance_steps);
        }
    }

    /// Feed one archive re-read event: content that had already been
    /// compacted away was needed again. Adapts the active horizon
    /// conservatively and counts toward the finished-work miss rate.
    pub fn feed_archive_miss(&self, distance_steps: f64) {
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.estimator.observe_archive_miss(distance_steps);
        }
    }

    /// Feed one observed offload outcome (`true` = content was read back later)
    /// so the re-read probability adapts online. No-op on a poisoned lock.
    pub fn feed_offload(&self, reread: bool) {
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.estimator.observe_offload(reread);
        }
    }

    /// Feed one observed step size in tokens for cliff and braking-margin
    /// statistics.
    pub fn feed_step(&self, tokens: u64) {
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.estimator.observe_step(tokens as f64);
        }
    }

    /// Feed one observed repeat-compression retention ratio.
    pub fn feed_fold_ratio(&self, ratio: f64) {
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.estimator.observe_fold(ratio);
        }
    }

    /// Current learned `(reuse_tau_steps, offload_q)` snapshot for audit and
    /// offline evaluation.
    pub fn estimate_snapshot(&self) -> (f64, f64) {
        self.current_estimates()
    }

    /// Full learned snapshot: active and baseline horizons, offload q, miss
    /// rate, repeat-compression ratio and braking margin for the given window.
    pub fn estimator_snapshot(&self, window_tokens: u64) -> EstimatorSnapshot {
        match self.runtime.lock() {
            Ok(runtime) => EstimatorSnapshot {
                tau: runtime.estimator.tau(),
                base_tau: runtime.estimator.base_tau(),
                offload_q: runtime.estimator.offload_q(),
                miss_rate: runtime.estimator.done_miss_rate(),
                fold_ratio: runtime.estimator.fold_ratio(),
                step_mean: runtime.estimator.step_mean(),
                braking_margin: runtime.estimator.braking_margin(window_tokens),
            },
            Err(_) => EstimatorSnapshot {
                tau: self.policy.reuse_tau_steps,
                base_tau: self.policy.reuse_tau_steps,
                offload_q: self.policy.offload_q,
                miss_rate: 0.0,
                fold_ratio: self.policy.repress_ratio,
                step_mean: self.policy.expected_step_tokens,
                braking_margin: 0.0,
            },
        }
    }

    /// Record a compaction: reset both pool rents, arm the post-compaction
    /// cooldown and count one finished-work compaction for the miss rate.
    fn note_compaction(&self) {
        if let Ok(mut runtime) = self.runtime.lock() {
            runtime.rent_done = 0.0;
            runtime.rent_active = 0.0;
            runtime.cooldown = true;
            // Keep `last_urgent_headroom` armed: if the hot size stays inside
            // the braking band before write-back lands, the debounce still
            // suppresses a duplicate urgent plan until the headroom shrinks.
            runtime.estimator.observe_done_compaction();
        }
    }

    /// Snapshot runtime values for one gate evaluation, accrue the current
    /// plan's net savings into the pool rents once per conversation version,
    /// and consume the post-compaction cooldown.
    fn runtime_snapshot(
        &self,
        version: u64,
        inputs: &GateInputs,
        hot_tokens: u64,
        window_tokens: u64,
    ) -> RuntimeSnapshot {
        let Ok(mut runtime) = self.runtime.lock() else {
            return RuntimeSnapshot {
                tau: self.policy.reuse_tau_steps,
                base_tau: self.policy.reuse_tau_steps,
                miss_rate: 0.0,
                fold_ratio: self.policy.repress_ratio,
                step_mean: self.policy.expected_step_tokens,
                rent_done: f64::INFINITY,
                rent_active: f64::INFINITY,
                cooldown: false,
            };
        };
        let cooldown = runtime.cooldown;
        runtime.cooldown = false;
        if runtime.last_rent_version != Some(version) {
            runtime.last_rent_version = Some(version);
            let done_rent = self.rent_for("done", inputs.done_net, hot_tokens, window_tokens);
            let active_rent = self.rent_for("active", inputs.active_net, hot_tokens, window_tokens);
            runtime.rent_done += done_rent;
            runtime.rent_active += active_rent;
        }
        RuntimeSnapshot {
            tau: runtime.estimator.tau(),
            base_tau: runtime.estimator.base_tau(),
            miss_rate: runtime.estimator.done_miss_rate(),
            fold_ratio: runtime.estimator.fold_ratio(),
            step_mean: runtime.estimator.step_mean(),
            rent_done: runtime.rent_done,
            rent_active: runtime.rent_active,
            cooldown,
        }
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

    /// Price one concrete plan: per-pool net reclaim, the retained suffix a
    /// prefix rewrite would re-bill, the expected summary total, the summary
    /// call count and the per-block age breakdown for active rework. Pricing
    /// the plan as built — instead of trusting the planner's gross freed
    /// figure — keeps a single merged raw block from presenting its whole size
    /// as net saving at face value.
    fn gate_inputs(&self, call: &CompactionCall<'_>, plan: &CompactionPlan) -> GateInputs {
        let costs: Vec<u64> = call
            .messages
            .iter()
            .map(|m| wf_llm::count::estimate_message_tokens_with(m, call.estimator) as u64)
            .collect();
        let estimates = self.policy.derive_estimates(call.state);
        let latest_seq = call.seqs.iter().copied().max().unwrap_or(0);
        let recent_messages = call
            .limits
            .recent_raw_turns
            .unwrap_or(RECENT_RAW_TURNS_DEFAULT)
            .saturating_mul(2);
        let block_age = |block_id: &str| -> (f64, bool, u64) {
            let Some(block) = call
                .state
                .blocks
                .iter()
                .find(|b| b.active && b.block_id == block_id)
            else {
                return (1.0, true, 0);
            };
            let max_seq = block
                .spans
                .iter()
                .map(|span| span.end)
                .max()
                .unwrap_or(latest_seq);
            let delta = latest_seq.saturating_sub(max_seq);
            let steps_ago = (delta.max(1)) as f64;
            let active = delta <= recent_messages as u64;
            (steps_ago, active, block.size_tokens)
        };
        let mut removed: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
        let mut covered_total = 0u64;
        let mut expected_summary = 0.0f64;
        let mut active_net = 0.0f64;
        let mut done_net = 0.0f64;
        let mut removed_blocks: Vec<RemovedBlock> = Vec::new();
        let mut removed_by_block: std::collections::BTreeMap<String, RemovedBlock> =
            std::collections::BTreeMap::new();
        for item in &plan.items {
            let Some((start, end)) = item.clamped_range(costs.len()) else {
                continue;
            };
            let covered_item: u64 = costs[start..end].iter().sum();
            for (offset, cost) in costs[start..end].iter().enumerate() {
                if removed.insert(start + offset) {
                    covered_total += *cost;
                }
            }
            let ratio = if item.depth == 0 {
                estimates.summary_ratio
            } else {
                estimates.repress_ratio
            };
            let summary_item = (covered_item as f64 * ratio)
                .round()
                .clamp(SUMMARY_TOKENS_MIN, SUMMARY_TOKENS_MAX);
            expected_summary += summary_item;
            let net_item = (covered_item as f64 - summary_item).max(0.0);
            let (steps_ago, active, block_tokens) = block_age(&item.block_id);
            if active {
                active_net += net_item;
            } else {
                done_net += net_item;
            }
            let entry = removed_by_block
                .entry(item.block_id.clone())
                .or_insert(RemovedBlock {
                    tokens: block_tokens.max(covered_item),
                    steps_ago,
                    active,
                });
            entry.tokens = entry.tokens.max(covered_item);
            entry.active = entry.active || active;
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
            let (steps_ago, active, block_tokens) = block_age(block_id);
            if active {
                active_net += block.size_tokens as f64;
            } else {
                done_net += block.size_tokens as f64;
            }
            removed_by_block
                .entry(block_id.clone())
                .or_insert(RemovedBlock {
                    tokens: block_tokens.max(block.size_tokens),
                    steps_ago,
                    active,
                });
        }
        removed_blocks.extend(removed_by_block.into_values());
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
        let total_net = (gross as f64 - expected_summary.round()).max(0.0);
        // Keep the pool split consistent with the rounded total net.
        let pool_sum = active_net + done_net;
        if pool_sum > 0.0 && (pool_sum - total_net).abs() > 1e-6 {
            let scale = total_net / pool_sum;
            active_net *= scale;
            done_net *= scale;
        }
        GateInputs {
            done_net,
            active_net,
            suffix_rewrite,
            expected_summary,
            call_count: plan.items.len().max(1) as u32,
            removed_blocks,
        }
    }

    fn record_assessment(&self, assessment: &EconomicAssessment) {
        if let Ok(mut slot) = self.last_assessment.lock() {
            *slot = Some(assessment.clone());
        }
    }

    /// Gate assessment for one concrete plan, recorded for audit. When
    /// `urgent` is present the braking valve bypasses the gate and the
    /// cooldown, recording the margin and whether the plan relaxed the tail.
    fn assess_plan(
        &self,
        call: &CompactionCall<'_>,
        plan: &CompactionPlan,
        urgent: Option<(f64, bool)>,
    ) -> EconomicAssessment {
        let inputs = self.gate_inputs(call, plan);
        let snapshot =
            self.runtime_snapshot(call.version, &inputs, call.hot_tokens, call.window_tokens);
        let tuned = EconomicPolicy {
            reuse_tau_steps: snapshot.tau,
            repress_ratio: snapshot.fold_ratio,
            ..self.policy.clone()
        };
        let est = tuned.derive_estimates(call.state);
        let active_removed: Vec<RemovedBlock> = inputs
            .removed_blocks
            .iter()
            .filter(|block| block.active)
            .copied()
            .collect();
        let pricing = PricingInputs {
            hot_tokens: call.hot_tokens,
            done_net: inputs.done_net,
            active_net: inputs.active_net,
            suffix_tokens: inputs.suffix_rewrite,
            summary_ratio: est.summary_ratio,
            compact_out_tokens: inputs.expected_summary,
            hysteresis: tuned.active_work_hysteresis.max(1.0),
            call_count: inputs.call_count,
            tau: snapshot.tau,
            base_tau: snapshot.base_tau,
            miss_rate: snapshot.miss_rate,
            active_removed: &active_removed,
            rent_done: snapshot.rent_done,
            rent_active: snapshot.rent_active,
            step_mean: snapshot.step_mean,
        };
        let mut assessment = tuned.assess_core(&pricing);
        match urgent {
            Some((margin, relaxed_tail)) => {
                assessment.should_compact = true;
                assessment.urgent_triggered = true;
                assessment.urgent_relaxed_tail = relaxed_tail;
                assessment.braking_margin_used = margin;
            }
            None => {
                if snapshot.cooldown {
                    // The settlement right after a compaction does not re-trigger
                    // the economic gate, so a queued plan is never duplicated
                    // before its write-back lands.
                    assessment.should_compact = false;
                }
            }
        }
        self.record_assessment(&assessment);
        assessment
    }

    /// Gate assessment for one concrete plan, recorded for audit.
    fn gate_assessment(
        &self,
        call: &CompactionCall<'_>,
        plan: &CompactionPlan,
    ) -> EconomicAssessment {
        self.assess_plan(call, plan, None)
    }

    /// Economic gate for the non-urgent band. Returns whether compaction pays.
    fn deserves_compaction(&self, call: &CompactionCall<'_>, plan: &CompactionPlan) -> bool {
        self.gate_assessment(call, plan).should_compact
    }

    /// Evaluate the braking-margin physical valve for one settlement. Fires
    /// when the headroom to the hard line is inside the braking margin and
    /// the headroom debounce allows it; records the headroom when it fires so
    /// the same hot size is not compacted twice in a row.
    fn urgent_check(&self, call: &CompactionCall<'_>) -> Option<UrgentDecision> {
        if !self.policy.braking_valve {
            return None;
        }
        let thresholds = resolve_compaction_thresholds(call.state.window_tokens, call.limits);
        let t_hard = thresholds.t_hard;
        if call.hot_tokens >= t_hard {
            return None;
        }
        let Ok(mut runtime) = self.runtime.lock() else {
            return None;
        };
        let window = call.window_tokens.max(call.state.window_tokens);
        let margin = runtime.estimator.braking_margin(window);
        let headroom = t_hard.saturating_sub(call.hot_tokens);
        if (headroom as f64) > margin {
            runtime.last_urgent_headroom = None;
            return None;
        }
        let step_p90 = runtime.estimator.step_p90();
        let step_max = runtime.estimator.step_max();
        let step_threshold = USER_TURN_PADDING_TOKENS.max(step_p90.round());
        let fire = match runtime.last_urgent_headroom {
            None => true,
            Some(last) => {
                (headroom as f64) <= (last as f64) - step_threshold
                    || (headroom as f64) <= step_max + USER_TURN_PADDING_TOKENS
            }
        };
        if !fire {
            return None;
        }
        runtime.last_urgent_headroom = Some(headroom);
        let needed = (step_p90.round() as u64).max(
            (call.hot_tokens + margin.round() as u64 + USER_TURN_PADDING_TOKENS as u64)
                .saturating_sub(t_hard),
        );
        Some(UrgentDecision {
            margin,
            needed_relief: needed,
        })
    }

    /// Urgent grading: keep the protected recent tail whenever the normal
    /// plan's net reclaim covers the relief needed for one large step; only
    /// relax the tail with an aggressive plan when that is insufficient.
    fn grade_urgent_plan(
        &self,
        call: &CompactionCall<'_>,
        normal: CompactionPlan,
        urgent: &UrgentDecision,
    ) -> (CompactionPlan, bool) {
        if !normal.is_empty() {
            let inputs = self.gate_inputs(call, &normal);
            let net = inputs.done_net + inputs.active_net;
            if net >= urgent.needed_relief as f64 {
                return (normal, false);
            }
        }
        let relaxed = build_plan(
            call.state,
            call.view,
            call.messages,
            call.history,
            call.seqs,
            call.hot_tokens,
            call.limits,
            true,
            call.estimator,
        );
        if !relaxed.is_empty() {
            (relaxed, true)
        } else {
            (normal, false)
        }
    }

    /// Pre-threshold cliff evaluation. When the hot view approaches a
    /// configured pricing cliff from below, every future turn past the
    /// cliff is billed at the multiplied rate, so waiting for the
    /// compact line forfeits the recovery even when the reclaim itself
    /// is profitable. This path evaluates earlier under the cliff pricing
    /// branch; sliver reclaims whose cliff benefit cannot cover the cost stay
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
        if assessment.cliff_triggered && assessment.should_compact {
            progress.report("plan", 1.0);
            self.note_compaction();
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

/// Public snapshot of the learned estimator values for audit and evaluation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EstimatorSnapshot {
    pub tau: f64,
    pub base_tau: f64,
    pub offload_q: f64,
    pub miss_rate: f64,
    pub fold_ratio: f64,
    pub step_mean: f64,
    pub braking_margin: f64,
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

    fn observe_archive_miss(&self, distance_steps: f64) {
        self.feed_archive_miss(distance_steps);
    }

    fn observe_offload(&self, reread: bool) {
        self.feed_offload(reread);
    }

    fn observe_step(&self, tokens: u64) {
        self.feed_step(tokens);
    }

    fn observe_fold(&self, ratio: f64) {
        self.feed_fold_ratio(ratio);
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
        if aggressive && plan.is_empty() {
            progress.report("hold", 1.0);
            return Ok(None);
        }

        // The hard-window valve always compacts: overflow safety is not traded
        // for economy. In the band below it, the braking-margin valve can fire
        // as an urgent compaction that bypasses the economic gate and cooldown.
        if !aggressive {
            if let Some(urgent) = self.urgent_check(call) {
                let (chosen, relaxed_tail) = self.grade_urgent_plan(call, plan, &urgent);
                if chosen.is_empty() {
                    progress.report("hold", 1.0);
                    return Ok(None);
                }
                let _ = self.assess_plan(call, &chosen, Some((urgent.margin, relaxed_tail)));
                progress.report("plan", 1.0);
                self.note_compaction();
                return Ok(Some(CompactionOutcome::View(ViewPlan {
                    items: chosen.items,
                    drops: chosen.drops,
                    directive: chosen.directive,
                    capped: chosen.capped,
                    aggressive: relaxed_tail,
                    freed_tokens: chosen.freed_tokens,
                })));
            }
        }
        if plan.is_empty() {
            progress.report("hold", 1.0);
            return Ok(None);
        }
        if !aggressive && !self.deserves_compaction(call, &plan) {
            progress.report("hold-economic", 1.0);
            return Ok(None);
        }

        progress.report("plan", 1.0);
        self.note_compaction();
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
        _range: wf_types::message::SeqRange,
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
        assert_eq!(p.pricing_cliff_multiplier, 2.0);
        assert_eq!(p.max_payback_calls, 60);
    }

    #[test]
    fn config_overrides_and_rejects_bad_values() {
        let p = EconomicPolicy::from_config(&json!({
            "price_rates": [2.5, 0.25, 15.0],
            "lambda": 1.5,
            "summary_ratio": 0.2,
            "pricing_cliff_tokens": 200000,
            "pricing_cliff_multiplier": 2.5,
            "offload_q": 2.0,
            "cache_write_multiplier": -1.0,
            "repress_ratio": 0.5,
        }));
        assert_eq!(p.price_rates, [2.5, 0.25, 15.0]);
        assert_eq!(p.lambda, 1.5);
        assert_eq!(p.summary_ratio, 0.2);
        assert_eq!(p.pricing_cliff_tokens, Some(200_000));
        assert_eq!(p.pricing_cliff_multiplier, 2.5);
        assert_eq!(p.repress_ratio, 0.5);
        // Out-of-range values keep defaults.
        assert_eq!(
            p.offload_q,
            INIT_OFFLOAD_ALPHA / (INIT_OFFLOAD_ALPHA + INIT_OFFLOAD_BETA)
        );
        assert_eq!(p.cache_write_multiplier, 1.0);
    }

    #[test]
    fn config_rejects_inverted_cache_discount() {
        // A cached read more expensive than an uncached one is invalid; the
        // default card stays in place.
        let p = EconomicPolicy::from_config(&json!({
            "price_rates": [0.5, 1.0, 5.0],
        }));
        assert_eq!(p.price_rates, [3.0, 0.3, 15.0]);
    }

    #[test]
    fn config_resolves_model_catalog_defaults() {
        let p = EconomicPolicy::from_config(&json!({
            "model": "provider/deepseek-flash-2025-09-29[1m]",
        }));
        assert_eq!(p.price_rates, [0.15, 0.003, 0.6]);
        assert_eq!(p.lambda, 2.0);
        let explicit = EconomicPolicy::from_config(&json!({
            "model": "deepseek-flash",
            "lambda": 1.25,
            "price_rates": [1.0, 0.1, 5.0],
        }));
        assert_eq!(explicit.lambda, 1.25);
        assert_eq!(explicit.price_rates, [1.0, 0.1, 5.0]);
        let gemini = EconomicPolicy::from_config(&json!({
            "model": "gemini-2.5-pro",
        }));
        assert_eq!(gemini.pricing_cliff_tokens, Some(200_000));
        let unknown = EconomicPolicy::from_config(&json!({ "model": "unknown-model" }));
        assert_eq!(unknown.price_rates, [3.0, 0.3, 15.0]);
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
    fn fixed_cost_grows_with_summary_call_count() {
        let p = EconomicPolicy::default();
        let one = p.fixed_compaction_cost_calls(100_000.0, 2_000.0, 5_000.0, 1);
        let three = p.fixed_compaction_cost_calls(100_000.0, 2_000.0, 5_000.0, 3);
        assert!(three > one);
        assert!((three - one - 200_000.0).abs() < 1e-9);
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
        // Hot just above the cliff, a large reclaim lands well below it.
        let a = p.assess(210_000, 120_000, 90_000);
        assert!(a.cliff_triggered);
        assert!(a.cliff_benefit >= a.cost, "{a:?}");
        assert!(a.should_compact);
    }

    #[test]
    fn tiny_cliff_reclaim_holds_when_cliff_benefit_cannot_pay() {
        let mut p = EconomicPolicy::default();
        p.pricing_cliff_tokens = Some(200_000);
        // Crossing the cliff is not enough: the cliff increment must cover
        // the compaction cost.
        let a = p.assess(210_000, 20_000, 190_000);
        assert!(a.cliff_triggered);
        assert!(!a.should_compact, "{a:?}");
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
        // EWMA from the calibrated prior with alpha 0.3 over two 0.05 samples.
        let expected_ratio = p.summary_ratio
            + (0.05 - p.summary_ratio) * (1.0 - (1.0 - CALIBRATION_EWMA_ALPHA).powi(2));
        assert!((est.summary_ratio - expected_ratio).abs() < 1e-9, "{est:?}");
        // Output EWMA from the calibrated prior toward samples 200, 100 (clamped to 300).
        assert!(est.compact_out_tokens < 1_000.0 && est.compact_out_tokens > 300.0);
    }

    #[test]
    fn derive_estimates_ewma_resists_a_single_outlier() {
        let p = EconomicPolicy::default();
        let mut blocks: Vec<wf_types::message::CompressionBlock> = (0..20)
            .map(|i| cb(&format!("c{i}"), BlockState::Compressed, 50, 1_000, true))
            .collect();
        let stable = CompactionState {
            blocks: blocks.clone(),
            ..Default::default()
        };
        let baseline = p.derive_estimates(&stable).summary_ratio;
        blocks.push(cb("outlier", BlockState::Compressed, 350, 1_000, true));
        let state = CompactionState {
            blocks,
            ..Default::default()
        };
        let est = p.derive_estimates(&state);
        assert!((baseline - 0.05).abs() < 0.01, "{baseline}");
        let moved = (est.summary_ratio - baseline).abs();
        let max_step = CALIBRATION_EWMA_ALPHA * (0.35 - baseline) + 1e-9;
        assert!(moved <= max_step, "single outlier moved ratio by {moved}");
        assert!(
            est.summary_ratio > 0.05 && est.summary_ratio < 0.16,
            "{est:?}"
        );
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
        let c = p.assess(205_000, 120_000, 85_000);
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
    fn longer_reuse_horizon_raises_expected_rework_cost() {
        // A longer horizon means a reclaimed block is likely to be needed
        // again for more future steps, so active rework rises rather than
        // shrinking: long horizons move the gate in the conservative direction.
        let mut short = EconomicPolicy::default();
        short.reuse_tau_steps = 4.0;
        let mut long = EconomicPolicy::default();
        long.reuse_tau_steps = 40.0;
        let state = CompactionState::default();
        let (hot, net, suffix) = (200_000u64, 60_000u64, 140_000u64);
        let a = short.assess_net_with_state(&state, hot, net, suffix, Some(1_000.0));
        let b = long.assess_net_with_state(&state, hot, net, suffix, Some(1_000.0));
        assert!(
            b.expected_rework_cost > a.expected_rework_cost,
            "longer tau must raise expected rework cost: {} vs {}",
            b.expected_rework_cost,
            a.expected_rework_cost
        );
        assert!(b.rework_prob_used > a.rework_prob_used);
        // Payback calls are bounded so a long horizon cannot run away.
        assert!(b.payback_calls <= long.max_payback_calls);
    }

    fn standard_pricing<'a>(
        done_net: f64,
        active_net: f64,
        active_removed: &'a [RemovedBlock],
        miss_rate: f64,
    ) -> PricingInputs<'a> {
        PricingInputs {
            hot_tokens: 200_000,
            done_net,
            active_net,
            suffix_tokens: 140_000,
            summary_ratio: 0.08,
            compact_out_tokens: 1_000.0,
            hysteresis: 2.0,
            call_count: 1,
            tau: 10.0,
            base_tau: 10.0,
            miss_rate,
            active_removed,
            rent_done: f64::INFINITY,
            rent_active: f64::INFINITY,
            step_mean: 2_000.0,
        }
    }

    #[test]
    fn done_pool_compacts_earlier_than_active_pool() {
        let p = EconomicPolicy {
            price_rates: [10.0, 1.0, 50.0],
            ..EconomicPolicy::default()
        };
        let removed = [RemovedBlock {
            tokens: 60_000,
            steps_ago: 1.0,
            active: true,
        }];
        let done = p.assess_core(&standard_pricing(60_000.0, 0.0, &[], 0.0));
        let active = p.assess_core(&standard_pricing(0.0, 60_000.0, &removed, 0.0));
        assert!(done.should_compact, "{done:?}");
        assert!(active.active_net_saved > 0.0);
        assert!(!active.should_compact, "{active:?}");
        assert!(active.cost > done.cost);
    }

    #[test]
    fn rent_gate_requires_current_period_rent_to_cover_cost() {
        let p = EconomicPolicy {
            price_rates: [10.0, 1.0, 50.0],
            ..EconomicPolicy::default()
        };
        let base = p.assess_core(&standard_pricing(60_000.0, 0.0, &[], 0.0));
        let mut pending = standard_pricing(60_000.0, 0.0, &[], 0.0);
        pending.rent_done = base.done_cost - 1.0;
        let held = p.assess_core(&pending);
        assert!(!held.should_compact, "{held:?}");
        let mut covered = standard_pricing(60_000.0, 0.0, &[], 0.0);
        covered.rent_done = base.done_cost;
        let due = p.assess_core(&covered);
        assert!(due.should_compact, "{due:?}");
        assert!(due.rent_done >= due.done_cost);
    }

    #[test]
    fn archive_miss_rate_prices_done_rework_and_raises_cost() {
        let p = EconomicPolicy {
            price_rates: [10.0, 1.0, 50.0],
            ..EconomicPolicy::default()
        };
        let clean = p.assess_core(&standard_pricing(60_000.0, 0.0, &[], 0.0));
        let missed = p.assess_core(&standard_pricing(60_000.0, 0.0, &[], 0.5));
        assert_eq!(clean.expected_rework_cost, 0.0);
        assert!(missed.expected_rework_cost > 0.0);
        assert!(missed.cost > clean.cost);
        assert_eq!(missed.miss_rate_used, 0.5);
    }

    #[test]
    fn active_rework_uses_per_block_age_and_reload_cap() {
        let p = EconomicPolicy::default();
        let old = RemovedBlock {
            tokens: 100_000,
            steps_ago: 30.0,
            active: true,
        };
        let fresh = RemovedBlock {
            tokens: 10_000,
            steps_ago: 1.0,
            active: true,
        };
        let (old_cost, old_prob) = p.active_rework_cost(20_000.0, &[old], 10.0);
        let (fresh_cost, fresh_prob) = p.active_rework_cost(20_000.0, &[fresh], 10.0);
        assert!(fresh_cost > old_cost, "{fresh_cost} vs {old_cost}");
        assert!(fresh_prob > old_prob);
        // Reload tokens are capped at the read hard cap regardless of block size.
        let huge = RemovedBlock {
            tokens: 10_000_000,
            steps_ago: 1.0,
            active: true,
        };
        let (huge_cost, _) = p.active_rework_cost(20_000.0, &[huge], 10.0);
        assert!((huge_cost - fresh_cost).abs() < 1e-6);
    }
}
