use serde::{Deserialize, Serialize};

use super::NodeExecutionResult;
use super::WorkflowExecutionStatus;
use crate::Id;
use crate::Timestamp;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowExecutionOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_steps: Option<u32>,
    /// Wall-clock timeout in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    /// Wall-clock execution budget in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_execution_time: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_checkpoints: Option<bool>,
    /// Default per-node timeout in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_timeout: Option<u64>,
    /// Maximum time the execution may stay paused in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_pause_duration: Option<u64>,
    /// Navigation-budget multiplier for the infinite-loop backstop: the
    /// runtime aborts when the navigation count exceeds
    /// `node_count * multiplier`. Legitimate loops re-arm the counter at
    /// LOOP_START, so this only bounds accidental cycles. `None` = default 5.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_navigation_multiplier: Option<u32>,
    /// Per-node revisit budget for free cycles (for example a receiver
    /// asking a sender to answer again). Each successful execution counts
    /// once; revisits beyond the budget are skipped. `None` falls back to
    /// the navigation multiplier default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycle_max_revisits_per_node: Option<u32>,
    /// Runtime-injected cap on `max_iterations` for LOOP_START nodes.
    /// Overrides the engine's built-in constant when set; `None` falls back
    /// to the engine default (10000).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loop_max_iterations_cap: Option<u32>,
    /// Optional per-execution filesystem scope. Missing inherits the parent
    /// execution then the global default; explicit values override per field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_scope: Option<crate::config::file_scope::ExecutionFileScope>,
    /// Policy pause declaration. `None` (and a disabled policy) keeps the gate
    /// off, so a deployment that never sets it behaves exactly as before.
    /// Persisted with the execution options, so a resume rebuilds the same
    /// gate from the record instead of a side channel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy_pause: Option<super::policy::PolicyPausePolicy>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowExecutionResultMetadata {
    pub status: WorkflowExecutionStatus,
    pub start_time: Timestamp,
    pub end_time: Timestamp,
    pub execution_time: i64,
    pub node_count: u32,
    pub error_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowExecutionResult {
    pub execution_id: Id,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<serde_json::Value>,
    pub execution_time: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_results: Option<Vec<NodeExecutionResult>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<WorkflowExecutionResultMetadata>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub errors: Option<Vec<String>>,
    pub workflow_retry_count: u32,
    pub total_retry_count: u32,
}
