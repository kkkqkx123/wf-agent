//! Independent evaluation for economic tool-output offloading.
//!
//! Compaction replay cannot judge ingest: its traces carry no tool
//! output sizes or reread events, and the shared `offload_q` config key
//! would couple the two policies. This file therefore characterizes
//! `IngestEconomics` on its own terms — exact thresholds, monotonicity,
//! and a deterministic cost simulation under an explicit model.
//!
//! Simulation model (cache-equivalent tokens, horizon = the policy's
//! own carry factor in turns): keeping an output of size S costs S per
//! carried turn; offloading costs the preview per carried turn plus one
//! reread round trip (`reread_cost_tokens`) if a reread occurs. Rereads
//! are generated with probability equal to the policy prior, so the
//! simulation measures realized cost around the ex-ante optimum rather
//! than re-deriving the decision rule.

use wf_execution_shared::ingest_preprocess::{
    approx_tokens, distill_tool_output_economic, IngestEconomics,
};

fn boundary(econ: &IngestEconomics) -> u64 {
    // First size at which the policy offloads; sizes are bounded by the
    // scan range used in these tests.
    (0..=200_000u64)
        .find(|&size| econ.should_offload(size))
        .expect("policy offloads somewhere in the scan range")
}

#[test]
fn default_threshold_is_the_size_floor() {
    let econ = IngestEconomics::default();
    // carried*3 > 0.1*1000 already holds above ~683 tokens, so the
    // 2000-token noise floor is the binding constraint by default.
    assert!(!econ.should_offload(1_999));
    assert!(econ.should_offload(2_000));
    assert_eq!(boundary(&econ), 2_000);
}

#[test]
fn threshold_monotonic_in_reread_probability_and_preview() {
    let base = IngestEconomics {
        min_tokens: 0,
        ..IngestEconomics::default()
    };
    let low_q = IngestEconomics {
        offload_q: 0.01,
        ..base.clone()
    };
    let mid_q = IngestEconomics {
        offload_q: 0.10,
        ..base.clone()
    };
    let high_q = IngestEconomics {
        offload_q: 0.50,
        ..base
    };
    assert!(boundary(&low_q) <= boundary(&mid_q));
    assert!(boundary(&mid_q) <= boundary(&high_q));

    let wide_preview = IngestEconomics {
        preview_tokens: 5_000,
        min_tokens: 0,
        ..IngestEconomics::default()
    };
    let narrow_preview = IngestEconomics {
        preview_tokens: 100,
        min_tokens: 0,
        ..IngestEconomics::default()
    };
    assert!(boundary(&wide_preview) > boundary(&narrow_preview));

    let eager_carry = IngestEconomics {
        carry_factor: 10.0,
        min_tokens: 0,
        ..IngestEconomics::default()
    };
    assert!(
        boundary(&eager_carry)
            < boundary(&IngestEconomics {
                min_tokens: 0,
                ..IngestEconomics::default()
            })
    );
}

#[test]
fn exact_threshold_without_size_floor() {
    // (S - 650) * 3 > 0.1 * 1000  <=>  S > 683.33, so 684 is the first
    // offloaded size when the floor is removed.
    let econ = IngestEconomics {
        min_tokens: 0,
        ..IngestEconomics::default()
    };
    assert_eq!(boundary(&econ), 684);
    assert!(!econ.should_offload(683));
    assert!(econ.should_offload(684));
}

#[test]
fn economic_distill_applies_the_same_gate_to_text() {
    let econ = IngestEconomics::default();
    let small = "a".repeat(400); // ~100 tokens: below every threshold
    assert_eq!(
        distill_tool_output_economic(
            wf_execution_shared::ingest_preprocess::ToolOutputKind::Command,
            &small,
            &econ,
        ),
        small,
    );
    let large = "a".repeat(40_000); // ~10k tokens: offloaded
    let distilled = distill_tool_output_economic(
        wf_execution_shared::ingest_preprocess::ToolOutputKind::Command,
        &large,
        &econ,
    );
    assert!(approx_tokens(&distilled) < approx_tokens(&large));
    assert!(!distilled.is_empty());
}

struct Lcg(u64);

impl Lcg {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 16) % bound
    }
}

/// Deterministic workload: tool outputs with a size mix and rereads at
/// the policy prior probability.
fn workload() -> Vec<(u64, bool)> {
    let mut rng = Lcg(0x1eaf);
    (0..600)
        .map(|_| {
            let u = rng.below(100);
            let size = if u < 60 {
                400 + rng.below(1_600)
            } else if u < 90 {
                2_000 + rng.below(8_000)
            } else {
                10_000 + rng.below(25_000)
            };
            let reread = rng.below(100) < 10;
            (size, reread)
        })
        .collect()
}

fn realized_cost(
    outputs: &[(u64, bool)],
    decide: impl Fn(u64) -> bool,
    econ: &IngestEconomics,
) -> f64 {
    let horizon = econ.carry_factor;
    outputs
        .iter()
        .map(|&(size, reread)| {
            if decide(size) {
                econ.preview_tokens.min(size) as f64 * horizon
                    + if reread {
                        econ.reread_cost_tokens as f64
                    } else {
                        0.0
                    }
            } else {
                size as f64 * horizon
            }
        })
        .sum()
}

#[test]
fn simulated_costs_rank_the_policy_between_the_baselines() {
    let econ = IngestEconomics::default();
    let outputs = workload();
    let policy_cost = realized_cost(&outputs, |s| econ.should_offload(s), &econ);
    let never_cost = realized_cost(&outputs, |_| false, &econ);
    let always_cost = realized_cost(&outputs, |_| true, &econ);
    eprintln!("ingest sim policy={policy_cost:.0} never={never_cost:.0} always={always_cost:.0}");
    // Measured ranking under this workload: never >> policy > always.
    // The policy trails always-offload because its 2000-token size
    // floor keeps the 650..2000 band inline, where offloading is
    // already cheaper in this model; the threshold characterization
    // tests above pin that floor as the binding constraint. The
    // assertions lock the ranking and its scale instead of pretending
    // the policy is ex-ante optimal at every size.
    assert!(
        policy_cost < never_cost / 2.0,
        "policy must decisively beat never-offload: {policy_cost} vs {never_cost}"
    );
    assert!(
        always_cost < policy_cost && policy_cost <= always_cost * 1.6,
        "policy must lane between the baselines: always={always_cost} policy={policy_cost}"
    );
}
