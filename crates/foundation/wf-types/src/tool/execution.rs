use serde::{Deserialize, Serialize};

/// Overflow outcome shared by every tool-result record. The truncation
/// marker is client-safe signal; `output_path` is a server-local spill
/// pointer that must never cross the API boundary in structured form
/// (see [`OverflowSpill::strip_server_pointer`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OverflowSpill {
    /// Whether the inline result was cut by the overflow policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    /// Spilled full output of a truncated result, readable on demand
    /// through the spill download endpoint. Server-local path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
}

impl OverflowSpill {
    /// Marker-only outcome: truncated with no spill file retained.
    pub fn truncated() -> Self {
        Self {
            truncated: Some(true),
            output_path: None,
        }
    }

    /// Truncated outcome whose full text spilled to `path`.
    pub fn spilled(path: String) -> Self {
        Self {
            truncated: Some(true),
            output_path: Some(path),
        }
    }

    /// Whether the inline result was cut, regardless of spill retention.
    pub fn is_truncated(&self) -> bool {
        self.truncated == Some(true)
    }

    /// Clear the server-local pointer before the record crosses the API
    /// boundary. The truncation marker stays: clients need the signal,
    /// never the path.
    pub fn strip_server_pointer(&mut self) {
        self.output_path = None;
    }
}

/// Authoritative coordinates of one audited tool call for spill fetch:
/// the iteration number plus the call's position in that iteration's
/// audit trail. Assigned where the audit record is appended, so the
/// pair addresses exactly the record the spill endpoint reads. Absent
/// on calls with no audit record and on calls whose overflow was not
/// retained; clients must never derive it from stream order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSpillRef {
    /// Iteration number carrying the audit record.
    pub iteration: u32,
    /// Position of the call inside the iteration's audit trail.
    pub index: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub tool_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    pub parameters: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub timestamp: super::super::Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_time: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolExecutionOptions {
    /// Per-call timeout in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retries: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_delay: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exponential_backoff: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolExecutionResult {
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Stable failure class of a failed result, mirroring the model-visible
    /// failure envelope. `None` on success and on results produced before
    /// classification existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub execution_time: i64,
    pub retry_count: u32,
    /// Structured retry hint for a failed result. The human-readable
    /// `error` text never carries protocol duties; retry loops read this
    /// field instead of parsing the message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
    /// Overflow outcome. Flattened so the wire shape keeps the historical
    /// `truncated` / `output_path` fields.
    #[serde(flatten)]
    pub spill: OverflowSpill,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolOutput {
    pub success: bool,
    pub content: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<crate::Metadata>,
}
