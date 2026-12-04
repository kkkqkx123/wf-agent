//! Execution lifecycle controls: cancel, pause and resume.

use crate::error::{CliError, CliResult};
use wf_client::WfClient;

pub(crate) async fn cancel_execution(client: &WfClient, id: &str) -> CliResult<serde_json::Value> {
    if let Ok(data) = client.cancel_execution(id).await {
        return Ok(data);
    }
    client
        .cancel_agent_loop(id)
        .await
        .map_err(|e| CliError::Business(format!("execution [{id}] cancel failed: {e}")))
}

pub(crate) async fn pause_execution(client: &WfClient, id: &str) -> CliResult<serde_json::Value> {
    if let Ok(data) = client.pause_execution(id).await {
        return Ok(data);
    }
    client
        .pause_agent_loop(id)
        .await
        .map_err(|e| CliError::Business(format!("execution [{id}] pause failed: {e}")))
}

pub(crate) async fn resume_execution(client: &WfClient, id: &str) -> CliResult<serde_json::Value> {
    if let Ok(data) = client.resume_execution(id).await {
        return Ok(data);
    }
    client
        .resume_agent_loop(id)
        .await
        .map_err(|e| CliError::Business(format!("execution [{id}] resume failed: {e}")))
}

/// Resume with an operator payload. The payload rides the resume body, so it
/// is applied before the remaining graph re-drives and never enters storage.
/// The server validates names, size and declared types; the CLI only forwards
/// what the caller supplied.
pub(crate) async fn resume_execution_with_payload(
    client: &WfClient,
    id: &str,
    variables: serde_json::Map<String, serde_json::Value>,
) -> CliResult<serde_json::Value> {
    let body = serde_json::json!({ "variables": variables });
    client
        .post_json(&format!("/api/v1/executions/{id}/resume"), &body)
        .await
        .map_err(|e| CliError::Business(format!("execution [{id}] resume failed: {e}")))
}
