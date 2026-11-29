//! Restricted string-value enumerations shared by the API layer.
//!
//! These enums replace free-form `String` fields whose values are drawn from
//! a fixed, closed set. Serialization uses `snake_case` so the JSON output is
//! byte-identical to the historical string values (see `wf-api` consumers:
//! variable history sources, script languages, error severity buckets and
//! performance/trend classifications).

use serde::{Deserialize, Serialize};

/// Source of a variable history entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VariableSource {
    /// The current storage record.
    Storage,
    /// The live execution entity.
    Live,
    /// The persisted execution record.
    Persisted,
    /// The latest checkpoint variable state.
    Checkpoint,
}

impl VariableSource {
    /// Canonical snake_case string of the source.
    pub fn as_str(&self) -> &'static str {
        match self {
            VariableSource::Storage => "storage",
            VariableSource::Live => "live",
            VariableSource::Persisted => "persisted",
            VariableSource::Checkpoint => "checkpoint",
        }
    }
}

/// Script executor language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptLanguage {
    Shell,
    Python,
    /// Accepted alias `js` on input (deserialization).
    #[serde(alias = "js")]
    JavaScript,
    Lua,
}

impl ScriptLanguage {
    /// Canonical snake_case string of the language.
    pub fn as_str(&self) -> &'static str {
        match self {
            ScriptLanguage::Shell => "shell",
            ScriptLanguage::Python => "python",
            ScriptLanguage::JavaScript => "javascript",
            ScriptLanguage::Lua => "lua",
        }
    }
}

/// Coarse error severity bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorSeverity {
    Warning,
    Critical,
}

impl ErrorSeverity {
    /// Canonical snake_case string of the severity.
    pub fn as_str(&self) -> &'static str {
        match self {
            ErrorSeverity::Warning => "warning",
            ErrorSeverity::Critical => "critical",
        }
    }
}

/// Performance bottleneck severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BottleneckSeverity {
    Low,
    Medium,
    High,
}

impl BottleneckSeverity {
    /// Canonical snake_case string of the severity.
    pub fn as_str(&self) -> &'static str {
        match self {
            BottleneckSeverity::Low => "low",
            BottleneckSeverity::Medium => "medium",
            BottleneckSeverity::High => "high",
        }
    }
}

/// Error count trend direction across an execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorTrend {
    Stable,
    Increasing,
    Decreasing,
}

impl ErrorTrend {
    /// Canonical snake_case string of the trend.
    pub fn as_str(&self) -> &'static str {
        match self {
            ErrorTrend::Stable => "stable",
            ErrorTrend::Increasing => "increasing",
            ErrorTrend::Decreasing => "decreasing",
        }
    }
}

/// Performance trend of node durations across an execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerformanceTrend {
    Stable,
    Improving,
    Degrading,
}

impl PerformanceTrend {
    /// Canonical snake_case string of the trend.
    pub fn as_str(&self) -> &'static str {
        match self {
            PerformanceTrend::Stable => "stable",
            PerformanceTrend::Improving => "improving",
            PerformanceTrend::Degrading => "degrading",
        }
    }
}

/// The middleware points the engine actually dispatches.
///
/// Twelve points, chosen for having a single injection site with a distinct
/// rewrite target: workflow start/end, node start/end, LLM request/response,
/// tool arguments/result, and the four CLI input-chain steps.
///
/// Values serialize in kebab-case. Unknown plugin-supplied names land in
/// [`MiddlewarePhase::Other`] so they round-trip for diagnostics, but the
/// engine never dispatches them: registration rejects `Other` through
/// [`MiddlewarePhase::validate_registration`], and removed points carry the
/// replacement mechanism in their rejection message.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MiddlewarePhase {
    BeforeWorkflowExecution,
    AfterWorkflowExecution,
    BeforeNodeExecution,
    AfterNodeExecution,
    BeforeLlmInvocation,
    AfterLlmInvocation,
    BeforeToolExecution,
    AfterToolExecution,
    /// Any other plugin-registered phase (round-trips as-is).
    #[serde(untagged)]
    Other(String),
}

impl MiddlewarePhase {
    /// Registration string of the phase. `Other` returns its raw value, so an
    /// unknown plugin phase round-trips unchanged.
    pub fn as_str(&self) -> &str {
        match self {
            MiddlewarePhase::BeforeWorkflowExecution => "before-workflow-execution",
            MiddlewarePhase::AfterWorkflowExecution => "after-workflow-execution",
            MiddlewarePhase::BeforeNodeExecution => "before-node-execution",
            MiddlewarePhase::AfterNodeExecution => "after-node-execution",
            MiddlewarePhase::BeforeLlmInvocation => "before-llm-invocation",
            MiddlewarePhase::AfterLlmInvocation => "after-llm-invocation",
            MiddlewarePhase::BeforeToolExecution => "before-tool-execution",
            MiddlewarePhase::AfterToolExecution => "after-tool-execution",
            MiddlewarePhase::Other(value) => value,
        }
    }
}

/// Why a middleware point was removed and where its responsibility went.
/// Removed points are rejected at registration with this hint, so a manifest
/// carrying an old name fails loudly instead of registering dead code.
pub fn removed_phase_hint(name: &str) -> Option<&'static str> {
    match name {
        "before-retrieval" | "after-retrieval" | "before-fusion" | "after-rerank" => Some(
            "retrieval shaping is covered by the retrieval contributions \
             (route-selector, postprocessor, retrieval advisor); middleware no \
             longer wraps retrieval",
        ),
        "on-error" => Some(
            "use the workflow error branch (isolated error scope) or the ON_ERROR hook point",
        ),
        "before-cli-dispatch" | "before-slash-expand" | "after-slash-expand"
        | "on-completion-request" => Some(
            "CLI input shaping needs a server round-trip per keystroke-batch, \
             and shell plugins are declarative-only by design; the CLI keeps \
             its declarative surface (cli-command, completion-provider, \
             setting-field) without a middleware channel",
        ),
        "on-checkpoint" | "on-resume" => Some(
            "use the checkpoint strategy plus the hook points that fire on \
             checkpoints, and apply_on_resume_variable_injections for resume",
        ),
        _ => None,
    }
}

impl MiddlewarePhase {
    /// The twelve dispatchable points, in declaration order. Used by
    /// registration-time validation and by diagnostics that list what a
    /// plugin may register.
    pub fn dispatchable() -> &'static [MiddlewarePhase] {
        &[
            MiddlewarePhase::BeforeWorkflowExecution,
            MiddlewarePhase::AfterWorkflowExecution,
            MiddlewarePhase::BeforeNodeExecution,
            MiddlewarePhase::AfterNodeExecution,
            MiddlewarePhase::BeforeLlmInvocation,
            MiddlewarePhase::AfterLlmInvocation,
            MiddlewarePhase::BeforeToolExecution,
            MiddlewarePhase::AfterToolExecution,
        ]
    }

    /// Registration-time check: only dispatchable points may be registered.
    ///
    /// `Other` is rejected because the engine has no call site for it, which
    /// is exactly the silent-dead-code failure this list exists to prevent.
    /// Removed points get the replacement hint instead of a generic error.
    pub fn validate_registration(&self) -> Result<(), String> {
        if self.is_known() {
            return Ok(());
        }
        let name = self.as_str();
        match removed_phase_hint(name) {
            Some(hint) => Err(format!(
                "middleware phase `{name}` was removed; {hint}"
            )),
            None => Err(format!(
                "middleware phase `{name}` is not dispatched by the engine; \
                 register one of: {}",
                MiddlewarePhase::dispatchable()
                    .iter()
                    .map(|phase| phase.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }
}

impl From<&str> for MiddlewarePhase {
    fn from(value: &str) -> Self {
        match value {
            "before-workflow-execution" => MiddlewarePhase::BeforeWorkflowExecution,
            "after-workflow-execution" => MiddlewarePhase::AfterWorkflowExecution,
            "before-node-execution" => MiddlewarePhase::BeforeNodeExecution,
            "after-node-execution" => MiddlewarePhase::AfterNodeExecution,
            "before-llm-invocation" => MiddlewarePhase::BeforeLlmInvocation,
            "after-llm-invocation" => MiddlewarePhase::AfterLlmInvocation,
            "before-tool-execution" => MiddlewarePhase::BeforeToolExecution,
            "after-tool-execution" => MiddlewarePhase::AfterToolExecution,
            other => MiddlewarePhase::Other(other.to_string()),
        }
    }
}

impl From<String> for MiddlewarePhase {
    fn from(value: String) -> Self {
        MiddlewarePhase::from(value.as_str())
    }
}

impl MiddlewarePhase {
    /// Whether this phase is one the engine actually dispatches. Anything
    /// other than `Other` round-trips through the recognized set; `Other`
    /// is a plugin-supplied phase the engine never invokes. Callers should
    /// warn when this returns `false` so a typo'd phase is not silently
    /// dead.
    pub fn is_known(&self) -> bool {
        matches!(
            self,
            MiddlewarePhase::BeforeWorkflowExecution
                | MiddlewarePhase::AfterWorkflowExecution
                | MiddlewarePhase::BeforeNodeExecution
                | MiddlewarePhase::AfterNodeExecution
                | MiddlewarePhase::BeforeLlmInvocation
                | MiddlewarePhase::AfterLlmInvocation
                | MiddlewarePhase::BeforeToolExecution
                | MiddlewarePhase::AfterToolExecution
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn middleware_phase_known_strings_round_trip() {
        assert_eq!(
            MiddlewarePhase::from("before-workflow-execution"),
            MiddlewarePhase::BeforeWorkflowExecution
        );
        assert_eq!(
            MiddlewarePhase::from("after-llm-invocation"),
            MiddlewarePhase::AfterLlmInvocation
        );
        assert_eq!(
            MiddlewarePhase::from("before-tool-execution"),
            MiddlewarePhase::BeforeToolExecution
        );
        assert_eq!(
            MiddlewarePhase::BeforeWorkflowExecution.as_str(),
            "before-workflow-execution"
        );
        assert_eq!(
            MiddlewarePhase::AfterToolExecution.as_str(),
            "after-tool-execution"
        );
    }

    #[test]
    fn every_dispatchable_phase_round_trips_and_validates() {
        assert_eq!(MiddlewarePhase::dispatchable().len(), 8);
        for phase in MiddlewarePhase::dispatchable() {
            assert!(phase.is_known());
            assert_eq!(&MiddlewarePhase::from(phase.as_str()), phase);
            assert!(phase.validate_registration().is_ok());
        }
    }

    #[test]
    fn removed_phase_names_are_rejected_with_their_replacement() {
        for (name, needle) in [
            ("on-checkpoint", "checkpoint"),
            ("on-resume", "checkpoint"),
            ("on-error", "ON_ERROR"),
            ("before-retrieval", "retrieval"),
            ("after-rerank", "retrieval"),
            ("before-fusion", "retrieval"),
            ("after-retrieval", "retrieval"),
            ("before-cli-dispatch", "CLI"),
        ] {
            let phase = MiddlewarePhase::from(name);
            assert_eq!(phase, MiddlewarePhase::Other(name.into()));
            let error = phase.validate_registration().unwrap_err();
            assert!(
                error.contains(name) && error.contains(needle),
                "rejection of {name} must name the point and its replacement: {error}"
            );
        }
    }

    #[test]
    fn unknown_phase_names_are_rejected_with_the_dispatchable_list() {
        let error = MiddlewarePhase::from("custom-phase")
            .validate_registration()
            .unwrap_err();
        assert!(error.contains("custom-phase"));
        assert!(error.contains("before-llm-invocation"));
    }

    #[test]
    fn middleware_phase_unknown_string_falls_to_other() {
        let unknown = MiddlewarePhase::from("custom-phase");
        assert_eq!(unknown, MiddlewarePhase::Other("custom-phase".into()));
        assert_eq!(unknown.as_str(), "custom-phase");
    }

    #[test]
    fn middleware_phase_serde_uses_kebab_case() {
        assert_eq!(
            serde_json::to_string(&MiddlewarePhase::BeforeNodeExecution).unwrap(),
            "\"before-node-execution\""
        );
        assert_eq!(
            serde_json::from_value::<MiddlewarePhase>("after-tool-execution".into()).unwrap(),
            MiddlewarePhase::AfterToolExecution
        );
    }
}
