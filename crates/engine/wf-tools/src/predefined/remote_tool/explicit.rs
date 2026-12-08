//! Explicit remote tools: one `remote_<name>` tool per backend entry.
//!
//! Registration pulls the backend catalogue and registers a namespaced
//! stateless tool per entry. Handlers only strip the connection parameter
//! and delegate to the shared client; a missing backend degrades to an
//! empty set so local tools always stay registered.

use std::sync::Arc;

use serde_json::Value;

use wf_types::tool::{Tool, ToolMetadata, ToolType};

use super::{
    classify_outcome_failure, explicit_tool_id, invocation_error, parse_risk_level,
    RemoteOutcomeFailure, CONNECTION_PARAM,
};
use crate::executor::StatelessAsyncHandler;
use crate::registry::ToolRegistry;
use wf_integration::remote_tool::{RemoteToolSpec, SharedRemoteToolClient};

/// Model-facing description marks the tool as remote and documents the
/// connection fallback.
fn describe(spec: &RemoteToolSpec, default_connection: Option<&str>) -> String {
    match default_connection {
        Some(connection) => format!(
            "{} (remote tool via ssh-wrapper on connection '{connection}' unless '{}' overrides it)",
            spec.description, CONNECTION_PARAM
        ),
        None => format!(
            "{} (remote tool via ssh-wrapper; pass '{}' to select the backend connection)",
            spec.description, CONNECTION_PARAM
        ),
    }
}

/// Registry-facing tool for one backend entry: converted input schema plus
/// an optional connection parameter, risk mirrored from the backend.
fn explicit_tool(spec: &RemoteToolSpec, default_connection: Option<&str>) -> Tool {
    let mut schema = crate::mcp::registration::convert_input_schema(&spec.input_schema);
    schema.properties.insert(
        CONNECTION_PARAM.to_string(),
        wf_types::tool::ToolPropertySchema::typed("string"),
    );
    if let Some(property) = schema.properties.get_mut(CONNECTION_PARAM) {
        property.description =
            Some("Backend connection name (falls back to the configured default)".to_string());
    }
    let risk = parse_risk_level(&spec.risk_level);
    Tool {
        id: explicit_tool_id(&spec.name),
        name: explicit_tool_id(&spec.name),
        description: describe(spec, default_connection),
        tool_type: ToolType::Stateless,
        parameters: Some(schema),
        metadata: Some(ToolMetadata {
            category: Some("remote".to_string()),
            tags: Some(vec!["remote".to_string(), spec.name.clone()]),
            documentation_url: None,
            custom_fields: None,
            risk_level: Some(risk),
            auto_approvable: None,
            create_checkpoint: None,
            exposure: None,
        }),
        config: None,
        enabled: Some(true),
        strict: None,
        default_timeout_ms: None,
    }
}

/// Envelope-shaped success value: the model sees the full backend output
/// with remote origin markers so audit and checkpoints stay distinguishable.
fn success_value(
    tool_id: &str,
    backend_tool: &str,
    connection: Option<&str>,
    outcome: &wf_integration::remote_tool::RemoteToolOutcome,
) -> Value {
    serde_json::json!({
        "remote": true,
        "tool": tool_id,
        "backend_tool": backend_tool,
        "connection": connection,
        "stdout": outcome.stdout,
        "stderr": outcome.stderr,
        "exitCode": outcome.exit_code,
        "data": outcome.data,
        "truncated": outcome.truncated,
        "output_path": outcome.output_path,
        "durationMs": outcome.duration_ms,
        "retryCount": outcome.retry_count,
    })
}

fn explicit_handler(
    client: &SharedRemoteToolClient,
    tool_id: &str,
    backend_tool: &str,
) -> StatelessAsyncHandler {
    let client = Arc::clone(client);
    let tool_id = tool_id.to_string();
    let backend_tool = backend_tool.to_string();
    Arc::new(move |parameters: Value, ctx| {
        let client = Arc::clone(&client);
        let tool_id = tool_id.clone();
        let backend_tool = backend_tool.clone();
        Box::pin(async move {
            let mut args = parameters;
            let connection = args
                .get(CONNECTION_PARAM)
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Some(object) = args.as_object_mut() {
                object.remove(CONNECTION_PARAM);
            }
            // The registry applies `ToolExecutionOptions.timeout` around the
            // executor; the backend budget is capped by the caller when one
            // is known, otherwise the configured budget applies. Engine
            // cancellation aborts the wait promptly.
            let cancellation = ctx.cancellation.clone();
            let outcome = client
                .run_tool_with_cancel(
                    &backend_tool,
                    &args,
                    connection.as_deref(),
                    None,
                    None,
                    cancellation,
                )
                .await
                .map_err(|error| invocation_error(&tool_id, &error))?;
            if !outcome.success {
                return match classify_outcome_failure(&tool_id, &outcome) {
                    RemoteOutcomeFailure::Typed(error) => Err(error),
                    RemoteOutcomeFailure::Payload(value) => Ok(value),
                };
            }
            Ok(success_value(
                &tool_id,
                &backend_tool,
                connection.as_deref(),
                &outcome,
            ))
        })
    })
}

/// Register explicit tools from an already fetched catalogue. Returns the
/// number of tools registered. Stale explicit ids absent from the catalogue
/// are pruned so the registry mirrors the backend instead of only growing.
pub fn register_remote_tools_from_specs(
    registry: &ToolRegistry,
    client: &SharedRemoteToolClient,
    specs: &[RemoteToolSpec],
) -> usize {
    let default_connection = client.config().default_connection.clone();
    let mut registered = 0;
    for spec in specs {
        let tool = explicit_tool(spec, default_connection.as_deref());
        let handler = explicit_handler(client, &tool.id.clone(), &spec.name);
        registry.register_tool(tool);
        registry.register_stateless_async_handler(&explicit_tool_id(&spec.name), handler);
        registered += 1;
    }
    super::prune_stale_remote_tools(registry, specs);
    registered
}

/// Fetch the backend catalogue and register explicit tools. A backend
/// failure propagates so the caller can warn and continue with local tools.
pub async fn register_remote_tools(
    registry: &ToolRegistry,
    client: &SharedRemoteToolClient,
) -> Result<usize, wf_integration::remote_tool::RemoteToolError> {
    let specs = client.list_tools().await?;
    Ok(register_remote_tools_from_specs(registry, client, &specs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_integration::remote_tool::RemoteToolConfig;

    fn test_client() -> SharedRemoteToolClient {
        Arc::new(wf_integration::remote_tool::SshWrapperClient::new(
            RemoteToolConfig {
                enabled: true,
                default_connection: Some("box".to_string()),
                ..RemoteToolConfig::default()
            },
        ))
    }

    fn exec_spec() -> RemoteToolSpec {
        RemoteToolSpec {
            name: "exec".to_string(),
            description: "Run a command".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": { "command": { "type": "string" } },
                "required": ["command"],
                "additionalProperties": false,
            }),
            risk_level: "execute".to_string(),
        }
    }

    #[test]
    fn explicit_tool_carries_connection_and_risk() {
        let tool = explicit_tool(&exec_spec(), Some("box"));
        assert_eq!(tool.id, "remote_exec");
        assert_eq!(tool.name, "remote_exec");
        let schema = tool.parameters.expect("schema present");
        assert!(schema.properties.contains_key("command"));
        assert!(schema.properties.contains_key(CONNECTION_PARAM));
        assert!(schema.required.contains(&"command".to_string()));
        assert!(!schema.required.contains(&CONNECTION_PARAM.to_string()));
        let risk = tool
            .metadata
            .expect("metadata present")
            .risk_level
            .expect("risk present");
        assert_eq!(risk, wf_types::tool::ToolRiskLevel::Execute);
        assert!(tool.description.contains("box"));
    }

    #[test]
    fn registration_namespaces_backend_tools() {
        let registry = ToolRegistry::new();
        let client = test_client();
        let count = register_remote_tools_from_specs(
            &registry,
            &client,
            &[
                exec_spec(),
                RemoteToolSpec {
                    name: "read_file".to_string(),
                    description: "Read".to_string(),
                    input_schema: serde_json::json!({"type": "object"}),
                    risk_level: "read_only".to_string(),
                },
            ],
        );
        assert_eq!(count, 2);
        let tool = registry
            .get_tool("remote_exec")
            .expect("explicit tool registered");
        assert_eq!(
            tool.metadata.and_then(|metadata| metadata.risk_level),
            Some(wf_types::tool::ToolRiskLevel::Execute)
        );
        assert!(registry.get_tool("remote_read_file").is_some());
        assert!(registry.get_tool("exec").is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn handler_delegates_with_connection_override() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let stub = dir.path().join("ssh-wrapper");
        std::fs::write(
            &stub,
            "#!/bin/sh\ncat > \"$0.stdin\"\necho \"$@\" > \"$0.args\"\ncat \"$0.outcome\"\n",
        )
        .expect("write stub");
        let mut permissions = std::fs::metadata(&stub).expect("stat").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&stub, permissions).expect("chmod");
        std::fs::write(
            dir.path().join("ssh-wrapper.outcome"),
            r#"{"success":true,"tool":"exec","exitCode":0,"stdout":"ok","stderr":"","durationMs":1,"truncated":false,"retryCount":0}"#,
        )
        .expect("write outcome");
        let client: SharedRemoteToolClient = Arc::new(
            wf_integration::remote_tool::SshWrapperClient::new(RemoteToolConfig {
                enabled: true,
                binary: stub.to_string_lossy().to_string(),
                ..RemoteToolConfig::default()
            }),
        );
        let registry = ToolRegistry::new();
        register_remote_tools_from_specs(&registry, &client, &[exec_spec()]);
        let ctx = crate::executor::trait_def::ToolExecutionContext::new("exec-1".into());
        let options = wf_types::tool::ToolExecutionOptions {
            timeout: None,
            retries: None,
            retry_delay: None,
            exponential_backoff: None,
        };
        let result = registry
            .execute_tool(
                "remote_exec",
                &serde_json::json!({ "command": "uptime", "connection": "other" }),
                &options,
                &ctx,
            )
            .await
            .expect("explicit call resolves");
        assert!(result.success);
        let recorded = std::fs::read_to_string(dir.path().join("ssh-wrapper.args"))
            .expect("stub recorded args");
        assert!(recorded.contains("--conn other"), "{recorded}");
        assert!(recorded.contains("--args-stdin"), "{recorded}");
        assert!(
            !recorded.contains("uptime"),
            "sensitive payload must travel over stdin, not argv: {recorded}"
        );
        let stdin_recorded = std::fs::read_to_string(dir.path().join("ssh-wrapper.stdin"))
            .expect("stub recorded stdin");
        assert!(stdin_recorded.contains("uptime"), "{stdin_recorded}");
        assert!(
            !stdin_recorded.contains("connection"),
            "connection must be stripped: {stdin_recorded}"
        );
    }

    #[test]
    fn resync_prunes_stale_explicit_tools() {
        let registry = ToolRegistry::new();
        let client = test_client();
        register_remote_tools_from_specs(
            &registry,
            &client,
            &[
                exec_spec(),
                RemoteToolSpec {
                    name: "old_tool".to_string(),
                    description: "Old".to_string(),
                    input_schema: serde_json::json!({"type": "object"}),
                    risk_level: "execute".to_string(),
                },
            ],
        );
        assert!(registry.get_tool("remote_old_tool").is_some());
        register_remote_tools_from_specs(&registry, &client, &[exec_spec()]);
        assert!(registry.get_tool("remote_exec").is_some());
        assert!(registry.get_tool("remote_old_tool").is_none());
    }
}
