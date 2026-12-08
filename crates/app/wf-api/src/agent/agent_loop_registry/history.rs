//! Iteration history and execution path queries of the agent loop registry.

use wf_execution_shared::types::state_manager::StateManager;
use wf_storage::adapter::base::BaseStorageAdapter;

use crate::agent::agent_loop_registry::summary::{all_summaries, summary};
use crate::agent::agent_loop_registry::types::{
    ExecutionPath, ExecutionPathIteration, IterationDetail, IterationHistorySummary, ToolCallInPath,
};
use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

/// Iteration history of an agent loop in chronological order.
pub async fn iteration_history(
    ctx: &ApiContext,
    agent_loop_id: &str,
) -> ApiResult<Vec<IterationDetail>> {
    if let Some(entity) = ctx.agent_loop(agent_loop_id) {
        let snapshot = entity
            .state
            .read()
            .await
            .create_snapshot()
            .await
            .map_err(|e| ApiError::execution(format!("state snapshot failed: {e}")))?;
        return Ok(snapshot
            .iteration_history
            .into_iter()
            .map(live_iteration_detail)
            .collect());
    }
    if let Some(record) = ctx.storage.agent_execution.load(agent_loop_id).await? {
        return Ok(record
            .iteration_history
            .unwrap_or_default()
            .into_iter()
            .map(persisted_iteration_detail)
            .collect());
    }
    Ok(Vec::new())
}

/// Full text of a spilled tool-call result, addressed by execution
/// coordinates (iteration number plus tool-call position). Local spills are
/// served from the files the spill mechanism wrote: the stored path is
/// canonicalized and must sit directly under a `tool-output` spill
/// directory, so the coordinates (which carry no path) can never steer
/// reads outside spill storage. Remote spills keep their pointer inside the
/// stored payload and are fetched through the registered remote tools, so a
/// remote path never enters local file checks. Returns `NotFound` when the
/// coordinates are unknown, no spill was retained, the file has since been
/// cleaned, or the remote backend is unreachable.
///
/// The truncation marker is independent of this endpoint: it reports that
/// truncation happened, never that the full text is still fetchable.
pub async fn read_tool_call_spill(
    ctx: &ApiContext,
    execution_id: &str,
    iteration: u32,
    index: usize,
) -> ApiResult<String> {
    let spill_id = format!("{execution_id}#{iteration}#{index}");
    let history = iteration_history(ctx, execution_id).await?;
    let Some(detail) = history.iter().find(|detail| detail.iteration == iteration) else {
        return Err(ApiError::NotFound {
            entity_type: "tool_call_spill".to_string(),
            id: spill_id,
        });
    };
    let Some(call) = detail.tool_calls.get(index) else {
        return Err(ApiError::NotFound {
            entity_type: "tool_call_spill".to_string(),
            id: spill_id,
        });
    };
    if let Some(path) = call.spill.output_path.as_deref() {
        let canonical =
            std::fs::canonicalize(path).map_err(|_| ApiError::NotFound {
                entity_type: "tool_call_spill".to_string(),
                id: spill_id.clone(),
            })?;
        let under_spill_dir = canonical.parent().and_then(|parent| parent.file_name()).is_some_and(
            |name| {
                let dir = name.to_string_lossy();
                dir == wf_tools::tool_output::SPILL_SUBDIR || dir == "wf-tool-output"
            },
        );
        if !under_spill_dir {
            return Err(ApiError::Validation(format!(
                "spill path for [{spill_id}] escapes spill storage"
            )));
        }
        let bytes = std::fs::read(&canonical).map_err(|_| ApiError::NotFound {
            entity_type: "tool_call_spill".to_string(),
            id: spill_id,
        })?;
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
    if let Some((path, connection)) = remote_spill_pointer(call.result.as_ref()) {
        if let Some(text) =
            fetch_remote_spill(ctx, execution_id, &path, connection.as_deref()).await
        {
            return Ok(text);
        }
    }
    Err(ApiError::NotFound {
        entity_type: "tool_call_spill".to_string(),
        id: spill_id,
    })
}

/// Remote spill pointer kept inside the stored payload for backend fetch.
/// Only payloads explicitly marked remote with a truncation signal qualify;
/// local bypass keys without the marker never take this path.
fn remote_spill_pointer(payload: Option<&serde_json::Value>) -> Option<(String, Option<String>)> {
    let object = payload?.as_object()?;
    if !object
        .get("remote")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
    {
        return None;
    }
    if !object
        .get("truncated")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
    {
        return None;
    }
    let path = ["output_path", "outputPath"]
        .into_iter()
        .filter_map(|key| object.get(key))
        .filter_map(|value| value.as_str())
        .find(|path| !path.is_empty())?;
    let connection = object
        .get("connection")
        .and_then(|value| value.as_str())
        .filter(|name| !name.is_empty())
        .map(str::to_string);
    Some((path.to_string(), connection))
}

/// Fetch a remote spill file through the registered remote tools. The
/// explicit namespaced tool is preferred when the stored call names a
/// connection; otherwise the proxied file tool serves the default
/// connection. Any failure degrades to `None` so the caller reports the
/// uniform not-found outcome.
async fn fetch_remote_spill(
    ctx: &ApiContext,
    execution_id: &str,
    path: &str,
    connection: Option<&str>,
) -> Option<String> {
    if ctx.tool_registry.get_tool("remote_read_file").is_some() {
        let mut params = serde_json::json!({ "path": path });
        if let Some(connection) = connection {
            params["connection"] = serde_json::Value::String(connection.to_string());
        }
        if let Ok(result) =
            crate::llm::tool::execute(ctx, "remote_read_file", &params, None, execution_id).await
        {
            if result.success {
                if let Some(payload) = result.result.as_ref() {
                    if let Some(text) = payload
                        .get("data")
                        .and_then(|data| data.get("content"))
                        .and_then(|content| content.as_str())
                    {
                        return Some(text.to_string());
                    }
                    if let Some(text) =
                        payload.get("stdout").and_then(|value| value.as_str())
                    {
                        if !text.is_empty() {
                            return Some(text.to_string());
                        }
                    }
                }
            }
        }
    }
    if ctx.tool_registry.get_tool("read_file").is_none() {
        return None;
    }
    let params = serde_json::json!({ "path": path });
    let result =
        crate::llm::tool::execute(ctx, "read_file", &params, None, execution_id).await.ok()?;
    if !result.success {
        return None;
    }
    match result.result {
        Some(serde_json::Value::String(text)) => Some(text),
        Some(payload) => payload
            .get("content")
            .and_then(|content| content.as_str())
            .map(str::to_string),
        None => None,
    }
}

/// Iteration history summary, or `None` when the agent loop is unknown.
pub async fn iteration_history_summary(
    ctx: &ApiContext,
    agent_loop_id: &str,
) -> ApiResult<Option<IterationHistorySummary>> {
    let Some(summary) = summary(ctx, agent_loop_id).await? else {
        return Ok(None);
    };
    let history = iteration_history(ctx, agent_loop_id).await?;
    let completed = history.iter().filter(|d| d.end_time > d.start_time).count();
    let mut total_duration = 0i64;
    let mut total_tool_calls = 0u32;
    for detail in &history {
        total_tool_calls += detail.tool_call_count;
        if detail.end_time > detail.start_time {
            total_duration += detail.duration.max(0);
        }
    }
    let average_duration = if completed > 0 {
        total_duration / completed as i64
    } else {
        0
    };
    Ok(Some(IterationHistorySummary {
        total_iterations: history.len() as u32,
        total_tool_calls,
        total_duration,
        average_duration,
        status: summary.status,
    }))
}

/// Execution path of an agent loop, or `None` when unknown.
pub async fn execution_path(
    ctx: &ApiContext,
    agent_loop_id: &str,
) -> ApiResult<Option<ExecutionPath>> {
    let Some(summary) = summary(ctx, agent_loop_id).await? else {
        return Ok(None);
    };
    let history = iteration_history(ctx, agent_loop_id).await?;
    let iterations = history
        .into_iter()
        .map(|detail| {
            let tool_calls = detail
                .tool_calls
                .iter()
                .map(|call| ToolCallInPath {
                    name: call.name.clone(),
                    status: if call.success {
                        "completed".to_string()
                    } else {
                        "failed".to_string()
                    },
                    start_time: detail.start_time,
                    end_time: Some(detail.end_time),
                })
                .collect::<Vec<_>>();
            ExecutionPathIteration {
                iteration: detail.iteration,
                tool_calls,
                duration: (detail.end_time > detail.start_time)
                    .then_some(detail.duration)
                    .or(None),
            }
        })
        .collect();
    Ok(Some(ExecutionPath {
        execution_id: agent_loop_id.to_string(),
        status: summary.status.clone(),
        total_iterations: summary.current_iteration,
        iterations,
        total_duration: match (summary.start_time, summary.end_time) {
            (Some(start), Some(end)) => Some(end - start),
            _ => None,
        },
    }))
}

/// Aggregate execution statistics across a set of agent loop summaries
/// (shared by `execution_statistics` in the registry facade and
/// `agent_execution_registry`).
pub fn aggregate_execution_statistics(
    summaries: &[crate::agent::agent_loop_registry::types::AgentLoopSummary],
) -> crate::agent::agent_loop_registry::types::AgentExecutionStatistics {
    let now = wf_common::now();
    let mut total_duration = 0i64;
    let mut completed_count = 0usize;
    let mut failed_count = 0usize;
    let mut cancelled_count = 0usize;
    let mut total_iterations = 0u32;
    let mut total_tool_calls = 0u32;

    for s in summaries {
        match s.status {
            wf_types::ExecutionStatus::Completed => completed_count += 1,
            wf_types::ExecutionStatus::Failed => failed_count += 1,
            wf_types::ExecutionStatus::Cancelled | wf_types::ExecutionStatus::Stopped => {
                cancelled_count += 1
            }
            _ => {}
        }
        match (s.start_time, s.end_time) {
            (Some(start), Some(end)) => total_duration += end - start,
            (Some(start), None) if s.status == wf_types::ExecutionStatus::Running => {
                total_duration += now - start;
            }
            _ => {}
        }
        total_iterations += s.current_iteration;
        total_tool_calls += s.tool_call_count;
    }

    let total = summaries.len();
    let avg_duration = if completed_count > 0 {
        total_duration / completed_count as i64
    } else {
        0
    };
    let success_rate = if total > 0 {
        crate::infra::util::round2(completed_count as f64 / total as f64 * 100.0)
    } else {
        0.0
    };
    let avg_iterations = if total > 0 {
        crate::infra::util::round2(total_iterations as f64 / total as f64)
    } else {
        0.0
    };
    let avg_tool_calls = if total > 0 {
        crate::infra::util::round2(total_tool_calls as f64 / total as f64)
    } else {
        0.0
    };

    crate::agent::agent_loop_registry::types::AgentExecutionStatistics {
        total,
        completed: completed_count,
        failed: failed_count,
        cancelled: cancelled_count,
        success_rate,
        avg_duration,
        total_iterations,
        avg_iterations_per_execution: avg_iterations,
        total_tool_calls,
        avg_tool_calls_per_execution: avg_tool_calls,
    }
}

/// Aggregated execution statistics across all agent loops (live +
/// persisted).
pub async fn execution_statistics(
    ctx: &ApiContext,
) -> ApiResult<crate::agent::agent_loop_registry::types::AgentExecutionStatistics> {
    let summaries = all_summaries(ctx).await;
    Ok(aggregate_execution_statistics(&summaries))
}

fn live_iteration_detail(record: wf_agent::state::IterationRecord) -> IterationDetail {
    let end_time = record.end_time.unwrap_or(record.start_time);
    let duration = match record.end_time {
        Some(end) => end - record.start_time,
        None => -1,
    };
    IterationDetail {
        iteration: record.iteration,
        start_time: record.start_time,
        end_time,
        duration,
        tool_call_count: record.tool_call_count,
        tool_calls: record.tool_calls,
        response_content: None,
    }
}

fn persisted_iteration_detail(
    record: wf_types::agent_execution::IterationRecord,
) -> IterationDetail {
    let end_time = record.completed_at.unwrap_or(record.started_at);
    let duration = match record.completed_at {
        Some(end) => end - record.started_at,
        None => -1,
    };
    let tool_calls = record
        .tool_calls
        .unwrap_or_default()
        .into_iter()
        .map(|call| {
            let error = call.error;
            wf_agent::state::ToolCallRecord {
                name: call.name,
                arguments: call.arguments,
                result: call.result,
                success: error.is_none(),
                error,
                tool_call_id: None,
                spill: call.spill,
                duration_ms: call
                    .completed_at
                    .map(|end| end - call.started_at)
                    .unwrap_or(0),
            }
        })
        .collect::<Vec<_>>();
    IterationDetail {
        iteration: record.iteration,
        start_time: record.started_at,
        end_time,
        duration,
        tool_call_count: tool_calls.len() as u32,
        tool_calls,
        response_content: record.response_content,
    }
}
