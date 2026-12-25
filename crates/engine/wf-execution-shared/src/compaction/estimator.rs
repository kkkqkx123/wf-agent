//! Online estimator bank for the economic compaction engine.
//!
//! This mirrors the adaptive subset of penro-loop's `SessionEstimators`: the
//! reuse horizon `tau` adapts with EWMA, single-step damping, Winsorization and
//! a strict `[TAU_MIN, TAU_MAX]` clamp, while the offload re-read probability
//! `q` follows a Beta-Binomial update with a sliding effective-sample cap.
//!
//! Cold-start priors flow in from the economic policy; every bound below is an
//! anti-oscillation guard, so a noisy session can never push the gate onto a
//! wild horizon. The bank is pure logic (no IO, no clock) and unit-tested.

/// Cold-start reuse horizon in steps (paper prior p50 ≈ 6–7).
pub const INIT_REUSE_TAU: f64 = 10.0;
/// Lower bound on the reuse horizon, preventing collapse on tiny bursts.
pub const TAU_MIN: f64 = 4.0;
/// Upper bound on the reuse horizon, preventing outlier lockup.
pub const TAU_MAX: f64 = 40.0;
/// Maximum single-update step change in the horizon, damping oscillation.
pub const TAU_MAX_STEP_DELTA: f64 = 8.0;
/// EWMA adaptation rate for the reuse horizon.
pub const EWMA_TAU_ALPHA: f64 = 0.25;

/// Beta-Binomial cold-start pseudo-counts (q0 = 1 / (1 + 9) = 0.10).
pub const INIT_OFFLOAD_ALPHA: f64 = 1.0;
/// Beta-Binomial cold-start pseudo-counts (complement of the re-read count).
pub const INIT_OFFLOAD_BETA: f64 = 9.0;
/// Sliding cap on the effective sample size so late-session evidence can never
/// freeze the prior.
pub const OFFLOAD_MAX_EFFECTIVE_N: f64 = 20.0;
/// Upper bound on the learned re-read probability.
pub const OFFLOAD_Q_MAX: f64 = 0.85;

fn clamp(value: f64, lo: f64, hi: f64) -> f64 {
    value.max(lo).min(hi)
}

/// Bounded, online-adaptive estimates consumed by the economic gate: the reuse
/// horizon `tau` and the offload re-read probability `q`. Seeded from static
/// policy priors and updated from observed reuse/offload events.
#[derive(Debug, Clone, PartialEq)]
pub struct ReuseEstimator {
    tau: f64,
    offload_alpha: f64,
    offload_beta: f64,
    observations: u64,
}

impl Default for ReuseEstimator {
    fn default() -> Self {
        Self {
            tau: INIT_REUSE_TAU,
            offload_alpha: INIT_OFFLOAD_ALPHA,
            offload_beta: INIT_OFFLOAD_BETA,
            observations: 0,
        }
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
            offload_alpha,
            offload_beta,
            observations: 0,
        }
    }

    /// Current reuse horizon in steps.
    pub fn tau(&self) -> f64 {
        self.tau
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

    /// Number of observed reuse/offload events fed so far.
    pub fn observations(&self) -> u64 {
        self.observations
    }

    /// Observe one reuse distance: how many steps back a compressed block was
    /// read again. Winsorize the sample, map it into the horizon, EWMA-smooth,
    /// damp the single step and clamp to `[TAU_MIN, TAU_MAX]`.
    pub fn observe_reuse(&mut self, distance_steps: f64) {
        self.observations += 1;
        if !distance_steps.is_finite() || distance_steps <= 0.0 {
            return;
        }
        let winsorized = distance_steps.min(TAU_MAX);
        // distance / ln 2 yields the step count at which reuse weight halves.
        let mapped = winsorized / std::f64::consts::LN_2;
        let raw_next = EWMA_TAU_ALPHA * mapped + (1.0 - EWMA_TAU_ALPHA) * self.tau;
        let damped = clamp(raw_next - self.tau, -TAU_MAX_STEP_DELTA, TAU_MAX_STEP_DELTA);
        self.tau = clamp(self.tau + damped, TAU_MIN, TAU_MAX);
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
    fn defaults_match_penro_priors() {
        let estimator = ReuseEstimator::default();
        assert_eq!(estimator.tau(), 10.0);
        assert!((estimator.offload_q() - 0.10).abs() < 1e-9);
        assert_eq!(estimator.observations(), 0);
    }

    #[test]
    fn from_prior_seeds_start_point_and_rejects_bad_input() {
        let seeded = ReuseEstimator::from_prior(20.0, 0.5);
        assert_eq!(seeded.tau(), 20.0);
        assert!((seeded.offload_q() - 0.5).abs() < 1e-9);
        // Out-of-range priors fall back to the cold-start defaults.
        let fallback = ReuseEstimator::from_prior(-1.0, 1.5);
        assert_eq!(fallback.tau(), INIT_REUSE_TAU);
        assert!((fallback.offload_q() - 0.10).abs() < 1e-9);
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
}
