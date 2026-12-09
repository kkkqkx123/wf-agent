use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::execution::ExecutionHierarchy;
use crate::message::{Message, MessageView};
use crate::Id;
use crate::Timestamp;

/// Agent loop state snapshot.
///
/// Optional fields: absent fields are simply skipped
/// during capture or restore.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentStateSnapshot {
    pub agent_loop_id: Id,
    pub status: String,
    pub current_iteration: u32,
    pub tool_call_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_snapshot: Option<Vec<Message>>,
    /// Read projection over the conversation history at capture time.
    /// Absent (old checkpoints) means the full history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_view: Option<MessageView>,
    /// Stable message sequence range covered by `conversation_snapshot`.
    /// Absent for checkpoints written before sequencing; restore backfills
    /// coordinates from zero in that case.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_seq_start: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_seq_end: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_next_seq: Option<u64>,
    /// Decision-track estimation ledger at capture time. Restoring it keeps
    /// compression emission guards consistent across a resume.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_ledger: Option<crate::llm::TokenLedger>,
    /// Cost-track token tracker state (opaque JSON, owned by `wf-llm`).
    /// Stored opaquely here to avoid a foundation-to-infra dependency.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_tracker: Option<serde_json::Value>,
    /// Budget-driven compaction state at capture time. Absent for
    /// checkpoints written before compaction; restore starts from an
    /// empty state and marks it dirty so the hot estimate is recomputed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_compaction: Option<crate::message::CompactionState>,
    /// User-defined folding anchors at capture time. Absent for checkpoints
    /// written before anchors; restore starts from an empty anchor list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_anchors: Option<Vec<crate::message::anchors::Anchor>>,
    /// Auto-compaction head at capture time. Absent for older checkpoints.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_auto_head: Option<crate::message::anchors::SeqHead>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_history: Option<Vec<serde_json::Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_streaming: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variable_snapshots: Option<HashMap<String, VariableSnapshot>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub started_at: Option<Timestamp>,
    pub completed_at: Option<Timestamp>,
    /// Execution error records (Plan C).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_records: Option<Vec<serde_json::Value>>,
    /// Cross-iteration retry tally per error kind: the per-call attempt
    /// budget restarts every iteration, so this total is what caps a run
    /// that keeps hitting the same kind of failure. Absent when no retry
    /// was granted yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_totals: Option<HashMap<crate::errors::ErrorKind, u32>>,
    /// Execution interruption records (Plan C).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interruption_records: Option<Vec<serde_json::Value>>,
    /// Execution event records (Plan C).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_records: Option<Vec<serde_json::Value>>,
    /// History of completed iterations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iteration_history: Option<Vec<serde_json::Value>>,
    /// The iteration record currently being executed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_iteration_record: Option<serde_json::Value>,
    /// Streaming message content in flight.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_message: Option<String>,
    /// Tool call ids waiting for results.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_tool_call_ids: Option<Vec<String>>,
    /// Trigger state (trigger fires / limits).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_state: Option<serde_json::Value>,
    /// Execution hierarchy metadata (children references).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hierarchy: Option<ExecutionHierarchy>,
    /// Messages from the conversation session (includeMessages content config).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub messages: Option<Vec<Message>>,
    /// Tool discovery state: tools formally activated via TOOL_VISIBILITY
    /// unblock and tools first invoked through the `general` tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_discovery_state: Option<serde_json::Value>,
    /// Tool names that failed permanently during the run. Informational
    /// terminal reporting carried across a restore.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permanently_failed_tools: Option<Vec<String>>,
    /// Declarative loop configuration the run was started with. Authoritative
    /// source for auto-resume; absent in checkpoints written before the
    /// migration, which are explicitly not auto-recoverable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loop_config: Option<crate::agent_execution::AgentLoopConfig>,
    /// Effective path authorization at capture time. Restoring uses this
    /// instead of re-deriving from host config, so model-facing notes stay
    /// consistent with the permissions actually restored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization: Option<crate::tool::path_grant::AuthorizationState>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VariableSnapshot {
    pub value: serde_json::Value,
    pub r#type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Whether the variable was updated since the previous checkpoint.
    pub updated: bool,
    pub source: String,
}
