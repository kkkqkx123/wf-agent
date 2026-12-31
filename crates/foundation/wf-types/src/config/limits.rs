use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LimitsConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentLimits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow: Option<WorkflowLimits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_defaults: Option<ExecutionDefaults>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compression: Option<CompressionLimits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compaction: Option<CompactionLimits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_context: Option<ChatContextPolicy>,
    /// Trigger listener runtime governance (concurrency gate, dispatch
    /// burst cap, multi-scope policy). Absent means the listener's
    /// production defaults apply; the section is passed through merging
    /// untouched because its defaults belong to the listener assembly.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger: Option<crate::trigger::TriggerRuntimeLimits>,
    /// Hook handler pipeline limits. The default timeout bounds handlers
    /// that declare no budget of their own, so every notification is
    /// time-bounded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hooks: Option<HookLimits>,
}

/// Hook handler pipeline limits.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct HookLimits {
    /// Default per-notification handler timeout in milliseconds, applied
    /// when a handler declares no budget. Zero is rejected at load time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_timeout_ms: Option<u64>,
}

/// Bounded-context policy for linear chat sessions. Disabled by default so
/// upgrading never changes existing session behavior; hosts opt in explicitly.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ChatContextPolicy {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Explicit per-request budget in tokens. Absent means derive from the
    /// serving profile model window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget_tokens: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct AgentLimits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_iterations_cap: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_max_iterations: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_concurrent: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_sub_agent_depth: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_pause_duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct WorkflowLimits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loop_max_iterations_cap: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycle_max_revisits_per_node: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loop_default_max_iterations: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_navigation_multiplier: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_concurrent: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ExecutionDefaults {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_execution_time_ms: Option<u64>,
}

/// Budget-driven compaction parameters. Ratios derive absolute thresholds
/// from the model window and must strictly increase
/// `h_target < t_handoff < t_compact < t_hard`; the absolute token values
/// gate first-time compression, re-compression and per-block sealing.
/// The pipeline stays single; `strategy` selects the named summary
/// workflows and planning advice, the engine still owns version anchors
/// and write-back. Absent means the built-in strategy.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct CompactionLimits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub h_target_ratio: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub t_handoff_ratio: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub t_compact_ratio: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub t_hard_ratio: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r_repress: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r_min_range: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub k_repress: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recent_raw_turns: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_distill: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_dedup: Option<bool>,
    /// Maximum summary-chain calls in one compaction round; overflow
    /// waits for the next settlement round.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_max_items: Option<usize>,
    /// Token budget of one summary call; oversized raw blocks split and
    /// adjacent small items merge against it. Absent means derived from
    /// the model window at use time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_call_budget_tokens: Option<u64>,
    /// Named compression strategy selecting summary workflows and planning
    /// advice. Absent or `builtin` means the built-in fold-summary chains.
    /// Any other name resolves to a summary workflow id contributed by
    /// configuration or plugins, with `-repress` suffixed for the
    /// re-compression chain when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strategy: Option<String>,
    /// Name of the compaction engine bound to an execution. Absent or
    /// `builtin` selects the native engine; any other name must resolve to a
    /// registered native engine factory at startup or the run fails loudly.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// Opaque engine-private configuration. The host never interprets it and
    /// passes it verbatim to the engine factory at instance construction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_config: Option<serde_json::Value>,
}

/// Compression service policy for the context-compression chain.
///
/// Timeout nesting (outer must cover the inner worst case):
/// `settle_timeout_ms` (emitter wait) >= `(1 + max_retries) * timeout_ms`
/// plus the backoffs, and `timeout_ms` bounds one summary run attempt
/// (node wrap of the summary LLM call included). Failed runs are retried
/// within the chain layer (`max_retries` additional attempts, exponential
/// backoff, reusing the same array-version anchor). What happens at the
/// terminal state is not decided here: it is declared by the summary
/// workflow resource (`compression_fallback` on the triggered-subworkflow
/// config), which chooses between failing the emitter onto the pause path
/// and landing a visible degraded window.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct CompressionLimits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tail_keep: Option<usize>,
    /// Additional summary runs after the first attempt. 0 disables chain
    /// retries (transport-level profile retries still apply).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u32>,
    /// Outer wall-clock budget for one summary run attempt (covers the
    /// sub-workflow and its write-back).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Budget for the emitting execution's wait (settle) for an in-flight
    /// compression to land before it pauses for external handling.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settle_timeout_ms: Option<u64>,
}
