//! Online estimator bank for the economic compaction engine.
//!
//! This mirrors the adaptive subset of penro-loop's `SessionEstimators`: the
//! reuse horizon `tau` adapts with EWMA, single-step damping, Winsorization and
//! a strict `[TAU_MIN, TAU_MAX]` clamp, while the offload re-read probability
//! `q` follows a Beta-Binomial update with a sliding effective-sample cap.
//! A stable baseline horizon `base_tau` tracks ordinary reuse observations and
//! is used for the finished-work payback window; archive misses inflate `tau`
//! only, so a session that keeps reopening archived content becomes more
//! conservative instead of more eager.
//!
//! The bank also tracks archive-miss counts against completed compactions
//! (the finished-work miss rate), an EWMA repeat-compression retention ratio,
//! and a bounded step-size sample window used for the cliff payback horizon
//! and the braking margin. Cold-start priors flow in from the economic policy;
//! every bound below is an anti-oscillation guard, so a noisy session can
//! never push the gate onto a wild horizon. The bank is pure logic (no IO, no
//! clock) and unit-tested.

/// Cold-start reuse horizon in steps, fitted from the wf replay fixtures:
/// the pooled reuse distance p50 is 13 steps, mapped through the half-life
/// relation `tau = p50 / ln 2` to 18.8 steps.
pub const INIT_REUSE_TAU: f64 = 18.8;
/// Lower bound on the reuse horizon, preventing collapse on tiny bursts.
pub const TAU_MIN: f64 = 4.0;
/// Upper bound on the reuse horizon, preventing outlier lockup.
pub const TAU_MAX: f64 = 40.0;
/// Maximum single-update step change in the horizon, damping oscillation.
pub const TAU_MAX_STEP_DELTA: f64 = 8.0;
/// EWMA adaptation rate for the reuse horizon.
pub const EWMA_TAU_ALPHA: f64 = 0.25;

/// Beta-Binomial cold-start pseudo-counts fitted from the wf fixtures:
/// 47 archive re-reads across 1631 work steps give an empirical rate of
/// 0.0288, which sits below the estimator's uncertainty floor of 1/(20+2)
/// at the effective sample cap. The prior therefore uses the strength-20
/// representable value just above the floor, q0 = 0.05.
pub const INIT_OFFLOAD_ALPHA: f64 = 1.0;
/// Beta-Binomial cold-start pseudo-counts (complement of the re-read count).
pub const INIT_OFFLOAD_BETA: f64 = 19.0;
/// Sliding cap on the effective sample size so late-session evidence can never
/// freeze the prior.
pub const OFFLOAD_MAX_EFFECTIVE_N: f64 = 20.0;
/// Upper bound on the learned re-read probability.
pub const OFFLOAD_Q_MAX: f64 = 0.85;

/// Factor applied to the active horizon on every observed archive miss.
pub const ARCHIVE_MISS_INFLATION: f64 = 1.35;
/// Cap on the finished-compaction sample count used by the miss-rate divisor.
pub const DONE_MISS_DENOMINATOR_CAP: u64 = 4;

/// Cold-start summary output size in tokens: pooled fixture work-step
/// output tokens p75 rounded to tens.
pub const INIT_COMPACT_OUT_TOKENS: f64 = 670.0;
/// Cold-start summary retention ratio: per-step output/input token ratio
/// p10 across the wf fixtures, rounded to two decimals.
pub const INIT_SUMMARY_RATIO: f64 = 0.06;
/// Cold-start repeat-compression summary retention ratio. Fixtures carry no
/// repeated compaction pairs, so the upstream prior stays in place until the
/// production write-back feeds `observe_fold`.
pub const INIT_FOLD_RATIO: f64 = 0.40;
/// EWMA adaptation rate for the repeat-compression ratio.
pub const FOLD_RATIO_ALPHA: f64 = 0.30;
/// Lower bound on the learned repeat-compression ratio.
pub const FOLD_RATIO_MIN: f64 = 0.15;
/// Upper bound on the learned repeat-compression ratio.
pub const FOLD_RATIO_MAX: f64 = 0.70;

/// Number of recent step samples kept for percentile estimation.
pub const STEP_SAMPLE_WINDOW: usize = 20;
/// Cold-start step size used before any sample is observed: pooled fixture
/// positive work-step token delta p50 rounded to tens.
pub const INIT_STEP_TOKENS: f64 = 930.0;
/// Per-step overhead added to the braking margin.
pub const BRAKING_MARGIN_OVERHEAD: f64 = 400.0;
/// Cap on the reload size of one archived block when pricing rework.
pub const READ_HARD_CAP_TOKENS: f64 = 4_000.0;

fn clamp(value: f64, lo: f64, hi: f64) -> f64 {
    value.max(lo).min(hi)
}

/// Bounded, online-adaptive estimates consumed by the economic gate: the reuse
/// horizon `tau`, the baseline horizon `base_tau`, the offload re-read
/// probability `q`, the finished-work miss rate, the repeat-compression ratio
/// and recent step-size statistics. Seeded from static policy priors and
/// updated from observed reuse/offload/archive events.
#[derive(Debug, Clone, PartialEq)]
pub struct ReuseEstimator {
    tau: f64,
    base_tau: f64,
    offload_alpha: f64,
    offload_beta: f64,
    observations: u64,
    archive_misses: u64,
    done_compactions: u64,
    fold_ratio: f64,
    step_samples: Vec<f64>,
}

impl Default for ReuseEstimator {
    fn default() -> Self {
        Self::from_prior(
            INIT_REUSE_TAU,
            INIT_OFFLOAD_ALPHA / (INIT_OFFLOAD_ALPHA + INIT_OFFLOAD_BETA),
        )
    }
}

impl ReuseEstimator {
    /// Seed the bank from the policy's static priors so a custom
    /// `reuse_tau_steps` / `offload_q` still defines where learning starts.
    /// Out-of-range priors fall back to the built-in cold-start values.
    pub fn from_prior(tau_prior: f64, offload_q_prior: f64) -> Self {
        let tau = if tau_prior.is_finite() && tau_prior > 0.0 {
            clamp(tau_prior, TAU_MIN, TAU_MAX)
        } else {
            INIT_REUSE_TAU
        };
        let (offload_alpha, offload_beta) =
            if offload_q_prior.is_finite() && offload_q_prior > 0.0 && offload_q_prior < 1.0 {
                // Preserve the cold-start evidence strength (alpha + beta = 10).
                let strength = INIT_OFFLOAD_ALPHA + INIT_OFFLOAD_BETA;
                (
                    offload_q_prior * strength,
                    (1.0 - offload_q_prior) * strength,
                )
            } else {
                (INIT_OFFLOAD_ALPHA, INIT_OFFLOAD_BETA)
            };
        Self {
            tau,
            base_tau: tau,
            offload_alpha,
            offload_beta,
            observations: 0,
            archive_misses: 0,
            done_compactions: 0,
            fold_ratio: INIT_FOLD_RATIO,
            step_samples: Vec::new(),
        }
    }

    /// Current reuse horizon in steps (archive-miss inflated).
    pub fn tau(&self) -> f64 {
        self.tau
    }

    /// Stable baseline reuse horizon in steps, driven by ordinary reuse
    /// observations only. The finished-work pool amortises over this horizon
    /// so archive misses do not inflate its payback window.
    pub fn base_tau(&self) -> f64 {
        self.base_tau
    }

    /// Current re-read probability, with an uncertainty floor so an empty bank
    /// never reports zero and a tiny sample never dominates the estimate.
    pub fn offload_q(&self) -> f64 {
        let total = self.offload_alpha + self.offload_beta;
        if total <= 0.0 {
            return INIT_OFFLOAD_ALPHA / (INIT_OFFLOAD_ALPHA + INIT_OFFLOAD_BETA);
        }
        let raw = self.offload_alpha / total;
        let floor = 1.0 / (total.min(OFFLOAD_MAX_EFFECTIVE_N) + 2.0);
        clamp(raw.max(floor), floor, OFFLOAD_Q_MAX)
    }

    /// Number of observed reuse/offload/archive events fed so far.
    pub fn observations(&self) -> u64 {
        self.observations
    }

    /// Number of archive re-reads observed.
    pub fn archive_misses(&self) -> u64 {
        self.archive_misses
    }

    /// Number of finished-work compactions recorded by the engine.
    pub fn done_compactions(&self) -> u64 {
        self.done_compactions
    }

    /// Observed probability that finished (compacted) content had to be
    /// reopened from the archive. Cold-start is zero: finished work is priced
    /// as zero expected rework until an actual archive miss is observed, and
    /// the rate is capped by a small denominator so a single miss does not
    /// dominate a long session.
    pub fn done_miss_rate(&self) -> f64 {
        if self.done_compactions == 0 || self.archive_misses == 0 {
            return 0.0;
        }
        let denominator = self.done_compactions.clamp(1, DONE_MISS_DENOMINATOR_CAP) as f64;
        (self.archive_misses as f64 / denominator).clamp(0.0, 1.0)
    }

    /// Current repeat-compression summary retention ratio.
    pub fn fold_ratio(&self) -> f64 {
        self.fold_ratio
    }

    /// Average observed step size in tokens (cold-start prior when empty).
    pub fn step_mean(&self) -> f64 {
        if self.step_samples.is_empty() {
            return INIT_STEP_TOKENS;
        }
        self.step_samples.iter().sum::<f64>() / self.step_samples.len() as f64
    }

    /// 90th-percentile observed step size in tokens (cold-start prior when
    /// empty).
    pub fn step_p90(&self) -> f64 {
        if self.step_samples.is_empty() {
            return INIT_STEP_TOKENS;
        }
        let mut sorted = self.step_samples.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let index = ((sorted.len() as f64 * 0.9).ceil() as usize)
            .saturating_sub(1)
            .min(sorted.len() - 1);
        sorted[index]
    }

    /// Maximum observed step size in tokens (cold-start prior when empty).
    pub fn step_max(&self) -> f64 {
        self.step_samples
            .iter()
            .copied()
            .fold(INIT_STEP_TOKENS, f64::max)
    }

    /// Headroom kept before the hard window line so one unexpected large step
    /// cannot overflow the window before the next settlement. The raw margin
    /// is `max(2 * p90, max) + overhead`, clamped into a window-relative band
    /// bounded by one and two read hard caps.
    pub fn braking_margin(&self, window_tokens: u64) -> f64 {
        let raw = (2.0 * self.step_p90()).max(self.step_max()) + BRAKING_MARGIN_OVERHEAD;
        if window_tokens == 0 {
            return raw;
        }
        let window = window_tokens as f64;
        let low = READ_HARD_CAP_TOKENS.min(0.35 * window);
        let high = (2.0 * READ_HARD_CAP_TOKENS).min(0.35 * window);
        clamp(raw, low.min(high), high.max(low))
    }

    fn apply_reuse_distance(&mut self, distance_steps: f64) {
        if !distance_steps.is_finite() || distance_steps <= 0.0 {
            return;
        }
        let winsorized = distance_steps.min(TAU_MAX);
        // distance / ln 2 yields the step count at which reuse weight halves.
        let mapped = winsorized / std::f64::consts::LN_2;
        self.base_tau = Self::ewma_step(self.base_tau, mapped);
        self.tau = Self::ewma_step(self.tau, mapped);
    }

    fn ewma_step(current: f64, mapped: f64) -> f64 {
        let raw_next = EWMA_TAU_ALPHA * mapped + (1.0 - EWMA_TAU_ALPHA) * current;
        let damped = clamp(raw_next - current, -TAU_MAX_STEP_DELTA, TAU_MAX_STEP_DELTA);
        clamp(current + damped, TAU_MIN, TAU_MAX)
    }

    /// Observe one reuse distance: how many steps back a compressed block was
    /// read again. Winsorize the sample, map it into the horizon, EWMA-smooth,
    /// damp the single step and clamp to `[TAU_MIN, TAU_MAX]`.
    pub fn observe_reuse(&mut self, distance_steps: f64) {
        self.observations += 1;
        self.apply_reuse_distance(distance_steps);
    }

    /// Observe one archive re-read: content that had already been compacted
    /// away is needed again. The event feeds the reuse horizon like an
    /// ordinary reuse observation, inflates the active horizon by
    /// `ARCHIVE_MISS_INFLATION` (capped) so future pricing stays conservative,
    /// and counts toward the finished-work miss rate.
    pub fn observe_archive_miss(&mut self, distance_steps: f64) {
        self.observations += 1;
        self.archive_misses += 1;
        self.apply_reuse_distance(distance_steps);
        self.tau = clamp(self.tau * ARCHIVE_MISS_INFLATION, TAU_MIN, TAU_MAX);
    }

    /// Record one completed compaction of finished work. The miss rate uses
    /// this count as its denominator.
    pub fn observe_done_compaction(&mut self) {
        self.done_compactions += 1;
    }

    /// Observe the retention ratio of one repeat compression (new summary
    /// tokens divided by previous summary tokens), EWMA-smoothed and clamped.
    pub fn observe_fold(&mut self, ratio: f64) {
        if !ratio.is_finite() || ratio <= 0.0 || ratio >= 1.0 {
            return;
        }
        let rounded = ratio.clamp(FOLD_RATIO_MIN, FOLD_RATIO_MAX);
        self.fold_ratio = clamp(
            FOLD_RATIO_ALPHA * rounded + (1.0 - FOLD_RATIO_ALPHA) * self.fold_ratio,
            FOLD_RATIO_MIN,
            FOLD_RATIO_MAX,
        );
    }

    /// Observe one step size in tokens (the hot-size growth of one work turn),
    /// keeping a bounded recent-sample window.
    pub fn observe_step(&mut self, tokens: f64) {
        if !tokens.is_finite() || tokens <= 0.0 {
            return;
        }
        if self.step_samples.len() >= STEP_SAMPLE_WINDOW {
            self.step_samples.remove(0);
        }
        self.step_samples.push(tokens);
    }

    /// Observe one offload outcome: `reread == true` when the offloaded content
    /// was needed again later. Beta-Binomial update with an effective-sample
    /// cap so the estimate keeps responding to recent behaviour.
    pub fn observe_offload(&mut self, reread: bool) {
        self.observations += 1;
        let total = self.offload_alpha + self.offload_beta;
        if total + 1.0 > OFFLOAD_MAX_EFFECTIVE_N {
            let scale = (OFFLOAD_MAX_EFFECTIVE_N - 1.0) / total;
            self.offload_alpha *= scale;
            self.offload_beta *= scale;
        }
        if reread {
            self.offload_alpha += 1.0;
        } else {
            self.offload_beta += 1.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_fixture_priors() {
        let estimator = ReuseEstimator::default();
        assert_eq!(estimator.tau(), INIT_REUSE_TAU);
        assert_eq!(estimator.base_tau(), INIT_REUSE_TAU);
        assert!(
            (estimator.offload_q() - INIT_OFFLOAD_ALPHA / (INIT_OFFLOAD_ALPHA + INIT_OFFLOAD_BETA))
                .abs()
                < 1e-9
        );
        assert_eq!(estimator.observations(), 0);
        assert_eq!(estimator.archive_misses(), 0);
        assert_eq!(estimator.done_miss_rate(), 0.0);
        assert!((estimator.fold_ratio() - INIT_FOLD_RATIO).abs() < 1e-9);
        assert!((estimator.step_mean() - INIT_STEP_TOKENS).abs() < 1e-9);
    }

    #[test]
    fn from_prior_seeds_start_point_and_rejects_bad_input() {
        let seeded = ReuseEstimator::from_prior(20.0, 0.5);
        assert_eq!(seeded.tau(), 20.0);
        assert_eq!(seeded.base_tau(), 20.0);
        assert!((seeded.offload_q() - 0.5).abs() < 1e-9);
        // Out-of-range priors fall back to the cold-start defaults.
        let fallback = ReuseEstimator::from_prior(-1.0, 1.5);
        assert_eq!(fallback.tau(), INIT_REUSE_TAU);
        assert!(
            (fallback.offload_q() - INIT_OFFLOAD_ALPHA / (INIT_OFFLOAD_ALPHA + INIT_OFFLOAD_BETA))
                .abs()
                < 1e-9
        );
    }

    #[test]
    fn long_reuse_distance_raises_tau_within_step_damping() {
        let mut estimator = ReuseEstimator::default();
        estimator.observe_reuse(40.0);
        // One observation cannot move tau by more than the damping limit.
        assert!(estimator.tau() <= INIT_REUSE_TAU + TAU_MAX_STEP_DELTA + 1e-9);
        assert!(estimator.tau() > INIT_REUSE_TAU);
        assert_eq!(estimator.observations(), 1);
    }

    #[test]
    fn repeated_long_reuse_converges_toward_cap() {
        let mut estimator = ReuseEstimator::default();
        for _ in 0..200 {
            estimator.observe_reuse(40.0);
        }
        assert!(estimator.tau() <= TAU_MAX + 1e-9);
        assert!(estimator.tau() > INIT_REUSE_TAU);
        assert!(estimator.base_tau() > INIT_REUSE_TAU);
    }

    #[test]
    fn short_reuse_lowers_tau_but_not_below_floor() {
        let mut estimator = ReuseEstimator::default();
        for _ in 0..200 {
            estimator.observe_reuse(1.0);
        }
        assert!(estimator.tau() >= TAU_MIN - 1e-9);
        assert!(estimator.tau() < INIT_REUSE_TAU);
    }

    #[test]
    fn non_positive_reuse_distance_is_counted_but_ignored() {
        let mut estimator = ReuseEstimator::default();
        estimator.observe_reuse(0.0);
        estimator.observe_reuse(f64::NAN);
        assert_eq!(estimator.tau(), INIT_REUSE_TAU);
        assert_eq!(estimator.observations(), 2);
    }

    #[test]
    fn offload_rereads_raise_q_and_misses_lower_it() {
        let mut up = ReuseEstimator::default();
        let baseline = up.offload_q();
        for _ in 0..10 {
            up.observe_offload(true);
        }
        assert!(up.offload_q() > baseline, "rereads must raise q");

        let mut down = ReuseEstimator::default();
        for _ in 0..20 {
            down.observe_offload(false);
        }
        assert!(down.offload_q() < baseline, "misses must lower q");
    }

    #[test]
    fn offload_q_stays_bounded() {
        let mut estimator = ReuseEstimator::default();
        for _ in 0..500 {
            estimator.observe_offload(true);
        }
        assert!(estimator.offload_q() <= OFFLOAD_Q_MAX + 1e-9);
        for _ in 0..500 {
            estimator.observe_offload(false);
        }
        assert!(estimator.offload_q() > 0.0);
    }

    #[test]
    fn archive_miss_inflates_active_horizon_and_raises_miss_rate() {
        let mut estimator = ReuseEstimator::default();
        let base = estimator.base_tau();
        estimator.observe_done_compaction();
        assert_eq!(estimator.done_compactions(), 1);
        assert_eq!(estimator.done_miss_rate(), 0.0);
        estimator.observe_archive_miss(5.0);
        assert_eq!(estimator.archive_misses(), 1);
        assert!(estimator.tau() > base, "archive miss must inflate tau");
        assert!(estimator.tau() <= TAU_MAX + 1e-9);
        assert!(estimator.done_miss_rate() > 0.0);
        // The baseline horizon is not inflated by archive misses alone.
        assert!(estimator.base_tau() <= estimator.tau());
    }

    #[test]
    fn done_miss_rate_is_capped_and_small_sample_bounded() {
        let mut estimator = ReuseEstimator::default();
        estimator.observe_done_compaction();
        estimator.observe_done_compaction();
        for _ in 0..10 {
            estimator.observe_archive_miss(1.0);
        }
        assert!((estimator.done_miss_rate() - 1.0).abs() < 1e-9);
        let mut fresh = ReuseEstimator::default();
        fresh.observe_archive_miss(1.0);
        assert_eq!(fresh.done_miss_rate(), 0.0);
    }

    #[test]
    fn fold_ratio_adapts_with_ewma_and_clamps() {
        let mut estimator = ReuseEstimator::default();
        for _ in 0..60 {
            estimator.observe_fold(0.15);
        }
        assert!((estimator.fold_ratio() - FOLD_RATIO_MIN).abs() < 0.02);
        let mut outlier = ReuseEstimator::default();
        let before = outlier.fold_ratio();
        outlier.observe_fold(0.99);
        let moved = outlier.fold_ratio() - before;
        let max_step = FOLD_RATIO_ALPHA * (FOLD_RATIO_MAX - before) + 1e-9;
        assert!(moved <= max_step, "one outlier moved ratio by {moved}");
        // Invalid samples are ignored.
        let unchanged = outlier.fold_ratio();
        outlier.observe_fold(0.0);
        outlier.observe_fold(f64::NAN);
        assert_eq!(outlier.fold_ratio(), unchanged);
    }

    #[test]
    fn step_stats_and_braking_margin_are_bounded() {
        let mut estimator = ReuseEstimator::default();
        assert!(estimator.step_mean() > 0.0);
        assert!(estimator.braking_margin(240_000) > 0.0);
        for tokens in [100.0, 200.0, 300.0, 10_000.0] {
            estimator.observe_step(tokens);
        }
        assert!(estimator.step_mean() < 10_000.0);
        assert!(estimator.step_p90() >= 300.0);
        assert_eq!(estimator.step_max(), 10_000.0);
        let margin = estimator.braking_margin(240_000);
        assert!(
            margin >= 2.0 * estimator.step_p90() + BRAKING_MARGIN_OVERHEAD - 1e-9
                || margin <= 8_000.0
        );
        assert!(margin <= 0.35 * 240_000.0 + 1e-9);
        // Window-relative clamp never exceeds two read hard caps.
        assert!(estimator.braking_margin(1_000_000) <= 2.0 * READ_HARD_CAP_TOKENS + 1e-9);
        // No samples never drives the margin below the read hard cap floor.
        let empty = ReuseEstimator::default();
        assert!(empty.braking_margin(240_000) >= READ_HARD_CAP_TOKENS.min(0.35 * 240_000.0) - 1e-9);
    }
}
