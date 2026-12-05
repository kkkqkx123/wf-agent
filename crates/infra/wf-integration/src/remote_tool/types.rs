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
}
