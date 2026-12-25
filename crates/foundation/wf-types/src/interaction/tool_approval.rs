use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PendingToolCallInfo {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk_level: Option<super::super::tool::ToolRiskLevel>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolApprovalRequestData {
    pub tool_call_id: String,
    pub tool_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_description: Option<String>,
    pub parameters: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk_level: Option<String>,
    /// Host-resolved network endpoints this tool will contact, supplied when
    /// the tool schema has no URL parameter to derive a domain from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_domains: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_queue: Option<Vec<PendingToolCallInfo>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_index: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tools: Option<u32>,
    /// Owning execution id, when the caller can attribute the call. The
    /// approval coordinator uses it to consult per-execution taint state
    /// (canary scan); `None` keeps the label-only escalation path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<String>,
    /// Provenance labels (`tool:detail`) of sensitive sources read earlier
    /// in this execution, snapshot at request construction. Empty for
    /// untainted executions; omitted from serialization when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taint_sources: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolApprovalResponseData {
    pub approved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edited_parameters: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_instruction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rejection_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continue_batch: Option<bool>,
}
