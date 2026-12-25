//! Acceptance semantics for the dev workflow assembly.
//!
//! Pure schema and routing types: what a mechanical gate result looks like,
//! what the semantic review reports, and how a verdict maps onto the graph
//! loop-back edges. No I/O and no LLM calls — command execution and the
//! review round stay with the runtime side that owns the script node.

use serde::{Deserialize, Serialize};

/// Upper bound on acceptance rework rounds before the workflow pauses for
/// a human instead of looping again.
pub const MAX_REWORK_ROUNDS: u32 = 3;

/// One mechanical gate run (compile, format, lint, ...).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GateResult {
    /// Gate identifier, e.g. `cargo_clippy`, `lint_ui`.
    pub gate: String,
    /// The exact command whose exit code decides the gate.
    pub command: String,
    /// `true` only when the command exited with status 0.
    pub passed: bool,
    /// Truncated raw output tail, for the review context and the report.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tail: Option<String>,
}

/// The semantic review's structured verdict.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// Acceptance standards met; finish the workflow.
    Pass,
    /// Standards not met but the direction is right; rerun execution.
    Rework,
    /// Directional drift; redo the design plan.
    Redesign,
}

/// One acceptance-standard check (AC-N) with evidence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StandardCheck {
    /// Standard identifier from the design plan, e.g. `AC-1`.
    pub standard_id: String,
    pub status: StandardStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
}

/// Completion state of one acceptance standard.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StandardStatus {
    Implemented,
    PartiallyImplemented,
    NotImplemented,
    Deviated,
}

/// Full acceptance report for one round.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AcceptanceReport {
    pub round: u32,
    pub gates: Vec<GateResult>,
    /// Per-standard completion checks from the semantic review.
    pub standard_checks: Vec<StandardCheck>,
    pub verdict: Verdict,
    /// What execution should do next when the verdict is `Rework` or
    /// `Redesign`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rework_instructions: Option<String>,
    /// True when every mechanical gate passed.
    #[serde(default)]
    pub gates_passed: bool,
}

impl AcceptanceReport {
    /// Assemble a report, deriving `gates_passed` from the gate list.
    pub fn new(
        round: u32,
        gates: Vec<GateResult>,
        standard_checks: Vec<StandardCheck>,
        verdict: Verdict,
        rework_instructions: Option<String>,
    ) -> Self {
        let gates_passed = gates.iter().all(|gate| gate.passed);
        Self {
            round,
            gates,
            standard_checks,
            verdict,
            rework_instructions,
            gates_passed,
        }
    }

    /// Target of the loop-back after this report, if any. The names match
    /// the node ids in the prebuilt dev workflow graph, so routing stays a
    /// straight lookup on the stored definition.
    pub fn next_target(&self) -> Option<&'static str> {
        match self.verdict {
            Verdict::Pass => None,
            Verdict::Rework => Some("execute"),
            Verdict::Redesign => Some("design"),
        }
    }

    /// Whether another rework round is allowed under the budget.
    pub fn within_rework_budget(&self) -> bool {
        self.round < MAX_REWORK_ROUNDS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate(passed: bool) -> GateResult {
        GateResult {
            gate: "cargo_clippy".to_string(),
            command: "cargo clippy --all-targets --all-features".to_string(),
            passed,
            output_tail: None,
        }
    }

    #[test]
    fn pass_has_no_loop_back() {
        let report = AcceptanceReport::new(1, vec![gate(true)], vec![], Verdict::Pass, None);
        assert!(report.gates_passed);
        assert_eq!(report.next_target(), None);
    }

    #[test]
    fn failed_gates_flip_gates_passed_even_with_pass_verdict() {
        let report = AcceptanceReport::new(
            1,
            vec![gate(true), gate(false)],
            vec![],
            Verdict::Pass,
            None,
        );
        assert!(!report.gates_passed);
        assert_eq!(report.next_target(), None);
    }

    #[test]
    fn rework_routes_to_execute_and_redesign_to_design() {
        let rework = AcceptanceReport::new(1, vec![], vec![], Verdict::Rework, Some("fix".into()));
        assert_eq!(rework.next_target(), Some("execute"));
        assert!(rework.within_rework_budget());
        let redesign = AcceptanceReport::new(1, vec![], vec![], Verdict::Redesign, None);
        assert_eq!(redesign.next_target(), Some("design"));
    }

    #[test]
    fn budget_closes_after_max_rounds() {
        let report =
            AcceptanceReport::new(MAX_REWORK_ROUNDS, vec![], vec![], Verdict::Rework, None);
        assert!(!report.within_rework_budget());
    }

    #[test]
    fn verdict_serde_uses_lowercase_wire_names() {
        assert_eq!(
            serde_json::from_value::<Verdict>(serde_json::json!("rework")).unwrap(),
            Verdict::Rework
        );
        assert_eq!(
            serde_json::to_value(Verdict::Redesign).unwrap(),
            serde_json::json!("redesign")
        );
    }
}
