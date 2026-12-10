//! Wire types of the remote-tool CLI contract.
//!
//! Field casing mirrors the ssh-wrapper envelope exactly (`inputSchema`,
//! `riskLevel`, `exitCode`, `outputPath`, ...). Missing optional fields
//! default so newer backends stay decodable; unknown fields are ignored.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One entry of `tool list --json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RemoteToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema (draft-07 subset) of the tool arguments.
    pub input_schema: Value,
    /// Backend risk classification: `read_only`, `write` or `execute`.
    pub risk_level: String,
}

impl RemoteToolSpec {
    /// Namespaced copy for exposing one backend's catalogue under a host
    /// prefix (for example a plugin integration backend's tool prefix).
    /// The description keeps the origin visible so audit can tell which
    /// backend a tool came from.
    pub fn namespaced(&self, prefix: &str, backend: &str) -> Self {
        Self {
            name: namespaced_tool_id(prefix, &self.name),
            description: format!("{} [{}]", self.description, backend),
            input_schema: self.input_schema.clone(),
            risk_level: self.risk_level.clone(),
        }
    }
}

/// Tool id for one backend tool under a host prefix. The prefix is
/// prepended verbatim; callers pass the effective prefix (trailing
/// separator included) so namespacing stays a pure string rule.
pub fn namespaced_tool_id(prefix: &str, name: &str) -> String {
    format!("{prefix}{name}")
}

/// Tool-level failure inside an otherwise successful call.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RemoteToolFailure {
    /// Stable failure class (`not_found`, `param_invalid`,
    /// `policy_denied`, `non_zero_exit`, `timeout`, ...).
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// Structured result of one `tool run --json` invocation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RemoteToolOutcome {
    pub success: bool,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub stdout: String,
    #[serde(default)]
    pub stderr: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RemoteToolFailure>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub retry_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcome_decodes_the_backend_envelope() {
        let outcome: RemoteToolOutcome = serde_json::from_value(serde_json::json!({
            "success": false,
            "tool": "exec",
            "exitCode": 1,
            "stdout": "out",
            "stderr": "err",
            "data": null,
            "error": { "code": "non_zero_exit", "message": "exit 1", "retryable": false },
            "durationMs": 12,
            "truncated": true,
            "retryCount": 0,
            "outputPath": "/tmp/full.log",
        }))
        .expect("envelope decodes");
        assert!(!outcome.success);
        assert_eq!(outcome.exit_code, Some(1));
        assert_eq!(outcome.error.as_ref().unwrap().code, "non_zero_exit");
        assert!(outcome.truncated);
        assert_eq!(outcome.output_path.as_deref(), Some("/tmp/full.log"));
    }

    #[test]
    fn outcome_tolerates_minimal_envelopes() {
        let outcome: RemoteToolOutcome = serde_json::from_value(serde_json::json!({
            "success": true,
            "tool": "stat",
        }))
        .expect("minimal envelope decodes");
        assert!(outcome.success);
        assert!(outcome.stdout.is_empty());
        assert!(!outcome.truncated);
    }

    #[test]
    fn spec_field_casing_matches_the_backend() {
        let spec: RemoteToolSpec = serde_json::from_value(serde_json::json!({
            "name": "exec",
            "description": "run",
            "inputSchema": { "type": "object" },
            "riskLevel": "execute",
        }))
        .expect("spec decodes");
        assert_eq!(spec.risk_level, "execute");
    }

    #[test]
    fn namespaced_specs_keep_origin_and_schema() {
        let spec = RemoteToolSpec {
            name: "exec".to_string(),
            description: "run".to_string(),
            input_schema: serde_json::json!({ "type": "object" }),
            risk_level: "execute".to_string(),
        };
        let namespaced = spec.namespaced("jira_", "jira");
        assert_eq!(namespaced.name, "jira_exec");
        assert_eq!(namespaced_tool_id("jira_", "exec"), "jira_exec");
        assert!(namespaced.description.contains("[jira]"));
        assert_eq!(namespaced.input_schema, spec.input_schema);
    }
}
