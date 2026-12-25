//! Acceptance semantics for the dev workflow assembly.
//!
//! The mechanical gate table and the shell wrapper that runs it, the
//! acceptance report schema, and the fail-closed verdict routing that
//! mirrors the graph edges. Command execution itself stays with the
//! workflow runtime: the gates node is a script node whose fixed
//! template this module builds, and the semantic review is a read-only
//! agent loop that never runs commands.

use serde::{Deserialize, Serialize};

/// Upper bound on acceptance rework rounds.
pub const MAX_REWORK_ROUNDS: u32 = 3;

/// Per-node revisit budget that bounds the dev workflow loop-backs:
/// the first execution plus `MAX_REWORK_ROUNDS` revisits. Callers start
/// the workflow with `cycle_max_revisits_per_node` set to this value;
/// the execution options are the only place the graph-level budget
/// lives, and exhausting it skips the looped nodes and fails the run
/// loudly instead of ending it as a silent pass.
pub const CYCLE_MAX_REVISITS_PER_NODE: u32 = MAX_REWORK_ROUNDS + 1;

/// Workflow variable the reviewer writes through its completion signal.
pub const VERDICT_VAR: &str = "verdict";
/// Workflow variable the gates script writes from its JSON output.
pub const GATES_PASSED_VAR: &str = "gates_passed";
/// Workflow variable carrying the reviewer's rework instructions.
pub const REWORK_INSTRUCTIONS_VAR: &str = "rework_instructions";
/// Workflow variable the design loop writes with the plan file path.
pub const PLAN_PATH_VAR: &str = "plan_path";
/// Workflow variable the confirmation gate writes from the user reply.
pub const DESIGN_APPROVED_VAR: &str = "design_approved";
/// Workflow variable carrying the truncated mechanical gate output.
pub const GATES_OUTPUT_TAIL_VAR: &str = "gates_output_tail";

/// Mechanical gate table: identifier and the exact shell command whose
/// exit code decides the gate. The gates script runs every entry on
/// every acceptance round; per-diff tailoring is not possible in a
/// stored definition, so entries a change cannot affect stay listed
/// here and are removed by editing the stored workflow.
pub const GATE_COMMANDS: &[(&str, &str)] = &[
    ("cargo_clippy", "cargo clippy --all-targets --all-features"),
    ("cargo_fmt", "cargo fmt --check"),
];

/// Build the gates script template from a gate table. The wrapper runs
/// each command into a scratch log, then prints one JSON line carrying
/// the combined pass flag and a sanitized output tail. It always exits
/// zero: the script node succeeding is what lets conditional routing
/// on `gates_passed` decide, and a wrapper failure degrades to a
/// missing or false flag, which the routing treats as not passed.
/// The template contains no variable-interpolation markers, so the
/// command text reaches the shell verbatim.
pub fn gates_script_template(commands: &[(&str, &str)]) -> String {
    let mut script = String::from("log=$(mktemp)\n: > $log\n");
    for (index, (gate, command)) in commands.iter().enumerate() {
        script.push_str(&format!("printf '%s\\n' '== {gate}' >> $log\n"));
        script.push_str(&format!("{command} >> $log 2>&1; g{index}=$?\n"));
    }
    script.push_str("tailv=$(tail -c 3000 $log | tr -d '\"\\\\' | tr '\\n\\t\\r' '   ')\n");
    // The shell text keeps single backslashes in the tr escape sets so
    // the first set deletes quotes and backslashes from the tail and
    // the second folds whitespace runs into spaces for the JSON line.
    script.push_str("rm -f $log\n");
    if commands.is_empty() {
        script.push_str("st=true\n");
    } else {
        let checks: Vec<String> = (0..commands.len())
            .map(|i| format!("[ $g{i} -eq 0 ]"))
            .collect();
        script.push_str(&format!(
            "if {}; then st=true; else st=false; fi\n",
            checks.join(" && ")
        ));
    }
    // Both expansions stay quoted: the tail contains spaces by
    // construction, and unquoted splitting would make printf reuse
    // the format once per word and emit concatenated JSON objects.
    script.push_str("printf '{\"gates_passed\":%s,\"output_tail\":\"%s\"}' \"$st\" \"$tailv\"");
    script
}

/// Gates script node payload for the dev workflow assembly: the fixed
/// gate template plus the output mappings that write `gates_passed`
/// and the output tail back as workflow variables.
pub fn gates_node_payload() -> serde_json::Value {
    serde_json::json!({
        "script_name": "dev-workflow-gates",
        "risk": "medium",
        "executor": "shell",
        "template": gates_script_template(GATE_COMMANDS),
        "output_mappings": [
            {"path": "gates_passed", "target": "variable", "key": GATES_PASSED_VAR},
            {"path": "output_tail", "target": "variable", "key": GATES_OUTPUT_TAIL_VAR},
        ],
    })
}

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

/// One acceptance-standard check with evidence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StandardCheck {
    /// Standard identifier copied from the design plan.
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

    /// The verdict routing actually acts on. A pass claim contradicted
    /// by a failed mechanical gate downgrades to rework: gates are
    /// deterministic evidence and outrank the reviewer's judgement,
    /// matching the graph edge that requires both the pass verdict
    /// and passing gates before the workflow may end.
    pub fn effective_verdict(&self) -> Verdict {
        match self.verdict {
            Verdict::Pass if !self.gates_passed => Verdict::Rework,
            verdict => verdict,
        }
    }

    /// Target of the loop-back after this report, if any. The names match
    /// the node ids in the prebuilt dev workflow graph, so routing stays a
    /// straight lookup on the stored definition.
    pub fn next_target(&self) -> Option<&'static str> {
        match self.effective_verdict() {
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
    fn failed_gates_downgrade_a_pass_verdict_to_rework() {
        let report = AcceptanceReport::new(
            1,
            vec![gate(true), gate(false)],
            vec![],
            Verdict::Pass,
            None,
        );
        assert!(!report.gates_passed);
        assert_eq!(report.effective_verdict(), Verdict::Rework);
        assert_eq!(report.next_target(), Some("execute"));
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
            serde_json::from_value::<Verdict>(serde_json::json!("rework"))
                .expect("lowercase verdict parses"),
            Verdict::Rework
        );
        assert_eq!(
            serde_json::to_value(Verdict::Redesign).expect("verdict serializes"),
            serde_json::json!("redesign")
        );
    }

    #[test]
    fn gates_template_runs_every_gate_and_reports_one_json_line() {
        let template = gates_script_template(GATE_COMMANDS);
        for (gate, command) in GATE_COMMANDS {
            assert!(template.contains(command), "{gate} command missing");
            assert!(template.contains(gate), "{gate} header missing");
        }
        assert!(template.contains("gates_passed"), "verdict JSON missing");
        assert!(
            template.contains("\"$st\" \"$tailv\""),
            "printf arguments must stay quoted against word splitting: {template}"
        );
        assert!(
            template.contains("tr '\\n\\t\\r' '   '"),
            "tail whitespace folding missing: {template}"
        );
        // No interpolation markers: the fixed command text must reach
        // the shell without the variable layer rewriting it.
        assert!(!template.contains("${"), "template carries a variable span");
        assert!(!template.contains("{{"), "template carries a template span");
        let payload = gates_node_payload();
        let mappings = payload["output_mappings"]
            .as_array()
            .expect("output mappings present");
        assert_eq!(mappings.len(), 2);
        assert_eq!(mappings[0]["key"], serde_json::json!(GATES_PASSED_VAR));
        assert_eq!(mappings[1]["key"], serde_json::json!(GATES_OUTPUT_TAIL_VAR));
    }

    #[test]
    fn revisit_budget_allows_the_first_run_plus_every_rework_round() {
        assert_eq!(
            CYCLE_MAX_REVISITS_PER_NODE,
            MAX_REWORK_ROUNDS + 1,
            "budget counts the initial execution plus each rework revisit"
        );
    }
}
