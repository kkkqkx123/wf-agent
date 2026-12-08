//! Predefined remote tools: explicit `remote_*` tools plus same-name
//! proxy overrides, both backed by the [`wf_integration::remote_tool`]
//! subprocess client.
//!
//! Explicit mode registers one namespaced tool per backend entry, so the
//! model sees remote tools alongside local ones and approval applies per
//! tool. Proxy mode keeps local tool names, schemas and risk levels and
//! only swaps the executor; every proxied result still carries remote
//! origin markers so audit and checkpoints can tell local from remote.

pub mod explicit;
pub mod mcp_backend;
pub mod proxy;

pub use explicit::{register_remote_tools, register_remote_tools_from_specs};
pub use mcp_backend::{register_remote_tools_from_mcp_specs, McpRemoteBackend};
pub use proxy::{
    proxy_risk_mismatches, register_remote_proxy, sync_remote_proxy, ProxyRiskMismatch,
    PROXY_TABLE, PROXY_TOOL_IDS,
};

use wf_types::tool::ToolRiskLevel;

use crate::error::ToolError;
use wf_integration::remote_tool::{RemoteToolError, RemoteToolOutcome};

/// Prefix namespacing explicit remote tools away from local tool ids.
pub const REMOTE_TOOL_PREFIX: &str = "remote_";
/// Injected model-facing parameter selecting the backend connection.
pub const CONNECTION_PARAM: &str = "connection";

/// Explicit tool id for one backend tool name.
pub fn explicit_tool_id(name: &str) -> String {
    format!("{REMOTE_TOOL_PREFIX}{name}")
}

/// Remove explicit tools whose backend entries vanished from the latest
/// catalogue. Only the namespaced explicit ids are touched; same-name
/// proxy overrides and local tools are never pruned.
pub fn prune_stale_remote_tools(
    registry: &crate::registry::ToolRegistry,
    specs: &[wf_integration::remote_tool::RemoteToolSpec],
) {
    use std::collections::HashSet;
    let live: HashSet<String> = specs
        .iter()
        .map(|spec| explicit_tool_id(&spec.name))
        .collect();
    for tool in registry.list_tools() {
        if !tool.id.starts_with(REMOTE_TOOL_PREFIX) {
            continue;
        }
        if live.contains(&tool.id) {
            continue;
        }
        registry.remove_tool(&tool.id);
        registry.unregister_stateless_handler(&tool.id);
    }
}

/// Mirror a backend risk string onto the local risk level. Unknown levels
/// fail closed to the most restrictive execute level.
pub fn parse_risk_level(level: &str) -> ToolRiskLevel {
    match level.to_ascii_lowercase().as_str() {
        "read_only" | "readonly" => ToolRiskLevel::ReadOnly,
        "write" => ToolRiskLevel::Write,
        _ => ToolRiskLevel::Execute,
    }
}

/// Map a call-chain failure to a typed execution error. Upstream failures
/// stay retryable through the engine classification; usage failures do not.
/// Forbidden connections are usage failures: the model named a connection
/// outside the configured allowlist and must pick another one.
pub fn invocation_error(tool_id: &str, error: &RemoteToolError) -> ToolError {
    match error {
        RemoteToolError::NoConnection => ToolError::ValidationFailed(format!(
            "remote tool '{tool_id}' names no connection and none is configured"
        )),
        RemoteToolError::Forbidden(name) => ToolError::ValidationFailed(format!(
            "remote tool '{tool_id}' connection '{name}' is not allowed"
        )),
        RemoteToolError::Timeout { timeout_ms } => ToolError::Timeout {
            tool_id: tool_id.to_string(),
            timeout_ms: *timeout_ms,
        },
        RemoteToolError::BinaryNotFound(detail)
        | RemoteToolError::SpawnFailed(detail)
        | RemoteToolError::Io(detail) => ToolError::TransportError(format!(
            "remote backend for '{tool_id}' is unavailable: {detail}"
        )),
        RemoteToolError::NonZeroExit { code, stderr } => ToolError::ExecutionFailed {
            tool_id: tool_id.to_string(),
            reason: format!("remote backend exited with status {code}: {stderr}"),
        },
        RemoteToolError::Protocol(detail) => ToolError::ExecutionFailed {
            tool_id: tool_id.to_string(),
            reason: format!("remote backend returned an undecodable envelope: {detail}"),
        },
    }
}

/// Shared remote origin marker attached to every remote success and failure
/// payload so audit and checkpoints can tell local from remote execution.
pub fn remote_marker(
    tool_id: &str,
    backend_tool: &str,
    connection: Option<&str>,
) -> serde_json::Value {
    serde_json::json!({
        "remote": true,
        "tool": tool_id,
        "backend_tool": backend_tool,
        "connection": connection,
    })
}

/// Outcome of checking a backend envelope: either a typed error or a
/// model-facing failure payload carrying the stable error code.
pub enum RemoteOutcomeFailure {
    Typed(ToolError),
    Payload(serde_json::Value),
}

fn failure_message(outcome: &RemoteToolOutcome) -> String {
    outcome
        .error
        .as_ref()
        .map(|failure| failure.message.clone())
        .unwrap_or_else(|| "remote tool reported failure".to_string())
}

/// Map a failed backend envelope. Transport-shaped failures keep their
/// typed errors (and retryability); policy and domain failures become
/// failure payloads so the stable backend code survives to the model.
pub fn classify_outcome_failure(
    tool_id: &str,
    outcome: &RemoteToolOutcome,
) -> RemoteOutcomeFailure {
    let code = outcome.error.as_ref().map(|failure| failure.code.as_str());
    match code {
        Some("timeout") => RemoteOutcomeFailure::Typed(ToolError::Timeout {
            tool_id: tool_id.to_string(),
            timeout_ms: outcome.duration_ms,
        }),
        Some("connect_failed")
        | Some("auth_failed")
        | Some("host_key_mismatch")
        | Some("io_error") => RemoteOutcomeFailure::Typed(ToolError::TransportError(format!(
            "remote backend for '{tool_id}' is unavailable: {}",
            failure_message(outcome)
        ))),
        Some("not_found") => {
            RemoteOutcomeFailure::Typed(ToolError::NotFound(failure_message(outcome)))
        }
        Some("param_invalid") => {
            RemoteOutcomeFailure::Typed(ToolError::ValidationFailed(failure_message(outcome)))
        }
        _ => {
            let error_code = match code {
                Some("policy_denied") => "tool_blocked",
                _ => "tool_reported_failure",
            };
            RemoteOutcomeFailure::Payload(serde_json::json!({
                "success": false,
                "remote": true,
                "tool": tool_id,
                "error": failure_message(outcome),
                "error_code": error_code,
                "backend_code": code,
                "exit_code": outcome.exit_code,
                "stdout": outcome.stdout,
                "stderr": outcome.stderr,
                "data": outcome.data,
                "truncated": outcome.truncated,
                "output_path": outcome.output_path,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_integration::remote_tool::{RemoteToolFailure, RemoteToolOutcome};

    fn failed_outcome(code: &str) -> RemoteToolOutcome {
        RemoteToolOutcome {
            success: false,
            tool: "exec".to_string(),
            exit_code: Some(1),
            stdout: String::new(),
            stderr: "boom".to_string(),
            data: None,
            error: Some(RemoteToolFailure {
                code: code.to_string(),
                message: format!("{code} happened"),
                retryable: false,
                hint: None,
            }),
            duration_ms: 7,
            truncated: false,
            retry_count: 0,
            output_path: None,
        }
    }

    #[test]
    fn risk_falls_back_to_execute() {
        assert_eq!(parse_risk_level("read_only"), ToolRiskLevel::ReadOnly);
        assert_eq!(parse_risk_level("write"), ToolRiskLevel::Write);
        assert_eq!(parse_risk_level("execute"), ToolRiskLevel::Execute);
        assert_eq!(parse_risk_level("mcp"), ToolRiskLevel::Execute);
        assert_eq!(parse_risk_level(""), ToolRiskLevel::Execute);
    }

    #[test]
    fn explicit_ids_are_namespaced() {
        assert_eq!(explicit_tool_id("exec"), "remote_exec");
    }

    #[test]
    fn invocation_errors_keep_retry_classes() {
        let timeout = invocation_error("remote_exec", &RemoteToolError::Timeout { timeout_ms: 5 });
        assert!(matches!(timeout, ToolError::Timeout { .. }));
        let missing = invocation_error("remote_exec", &RemoteToolError::NoConnection);
        assert!(matches!(missing, ToolError::ValidationFailed(_)));
        let forbidden =
            invocation_error("remote_exec", &RemoteToolError::Forbidden("other".into()));
        assert!(matches!(forbidden, ToolError::ValidationFailed(_)));
        let gone = invocation_error(
            "remote_exec",
            &RemoteToolError::BinaryNotFound("nope".into()),
        );
        assert!(matches!(gone, ToolError::TransportError(_)));
    }

    #[test]
    fn backend_timeout_maps_to_typed_timeout() {
        let failure = classify_outcome_failure("remote_exec", &failed_outcome("timeout"));
        assert!(matches!(
            failure,
            RemoteOutcomeFailure::Typed(ToolError::Timeout { .. })
        ));
    }

    #[test]
    fn backend_transport_failures_map_to_typed_upstream() {
        for code in [
            "connect_failed",
            "auth_failed",
            "host_key_mismatch",
            "io_error",
        ] {
            let failure = classify_outcome_failure("remote_exec", &failed_outcome(code));
            assert!(
                matches!(
                    failure,
                    RemoteOutcomeFailure::Typed(ToolError::TransportError(_))
                ),
                "{code}"
            );
        }
    }

    #[test]
    fn backend_not_found_and_param_invalid_stay_typed() {
        let missing = classify_outcome_failure("remote_exec", &failed_outcome("not_found"));
        assert!(matches!(
            missing,
            RemoteOutcomeFailure::Typed(ToolError::NotFound(_))
        ));
        let invalid = classify_outcome_failure("remote_exec", &failed_outcome("param_invalid"));
        assert!(matches!(
            invalid,
            RemoteOutcomeFailure::Typed(ToolError::ValidationFailed(_))
        ));
    }

    #[test]
    fn policy_denial_becomes_blocked_payload() {
        let failure = classify_outcome_failure("remote_exec", &failed_outcome("policy_denied"));
        match failure {
            RemoteOutcomeFailure::Payload(value) => {
                assert_eq!(value["success"], false);
                assert_eq!(value["error_code"], "tool_blocked");
                assert_eq!(value["backend_code"], "policy_denied");
            }
            RemoteOutcomeFailure::Typed(_) => panic!("policy denial must stay a payload"),
        }
    }

    #[test]
    fn domain_failures_become_reported_payloads() {
        let failure = classify_outcome_failure("remote_exec", &failed_outcome("non_zero_exit"));
        match failure {
            RemoteOutcomeFailure::Payload(value) => {
                assert_eq!(value["error_code"], "tool_reported_failure");
                assert_eq!(value["exit_code"], 1);
                assert_eq!(value["stderr"], "boom");
            }
            RemoteOutcomeFailure::Typed(_) => panic!("domain failure must stay a payload"),
        }
    }

    #[test]
    fn prune_keeps_local_and_proxy_names() {
        use wf_integration::remote_tool::RemoteToolSpec;
        let registry = crate::registry::ToolRegistry::new();
        registry.register_tool(wf_types::tool::Tool {
            id: "read_file".into(),
            name: "read_file".into(),
            description: "local".into(),
            tool_type: wf_types::tool::ToolType::Stateless,
            parameters: None,
            metadata: None,
            config: None,
            enabled: Some(true),
            strict: None,
            default_timeout_ms: None,
        });
        registry.register_tool(wf_types::tool::Tool {
            id: "remote_gone".into(),
            name: "remote_gone".into(),
            description: "stale".into(),
            tool_type: wf_types::tool::ToolType::Stateless,
            parameters: None,
            metadata: None,
            config: None,
            enabled: Some(true),
            strict: None,
            default_timeout_ms: None,
        });
        prune_stale_remote_tools(
            &registry,
            &[RemoteToolSpec {
                name: "kept".to_string(),
                description: "kept".to_string(),
                input_schema: serde_json::json!({"type": "object"}),
                risk_level: "execute".to_string(),
            }],
        );
        assert!(registry.get_tool("read_file").is_some());
        assert!(registry.get_tool("remote_gone").is_none());
    }
}
