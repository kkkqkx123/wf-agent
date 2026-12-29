use serde::Serialize;

use wf_storage::adapter::agent_execution::AgentExecutionListOptions;
use wf_storage::adapter::base::BaseStorageAdapter;
use wf_types::execution::ExecutionType;
use wf_types::ExecutionStatus;

use crate::agent::agent_loop_registry::{AgentExecutionStatistics, AgentLoopStatistics};
use crate::infra::context::ApiContext;
use crate::infra::error::ApiResult;

/// Agent execution query filter.
#[derive(Debug, Clone, Default)]
pub struct AgentExecutionFilter {
    pub status: Option<ExecutionStatus>,
    /// Agent definition id (all runs of the definition).
    pub agent_id: Option<String>,
    /// Executor filter. Live loops always run the agent executor, so a
    /// `Chat` filter excludes every live record.
    pub execution_type: Option<ExecutionType>,
    /// Inclusive lower bound on the execution start time (ms epoch).
    pub started_from: Option<i64>,
    /// Inclusive upper bound on the execution start time (ms epoch).
    pub started_to: Option<i64>,
    /// Owning business directory the request is scoped to. `Some` keeps
    /// only runs stamped with that directory; `None` (directory-less
    /// request) keeps only unowned runs.
    pub directory: Option<String>,
    /// Conversation shape of a chat session. Live loops never carry a
    /// shape, so a shape filter excludes every live record.
    pub session_shape: Option<wf_types::conversation::SessionShape>,
}

/// Execution summary of an agent loop.
#[derive(Debug, Clone, Serialize)]
pub struct AgentExecutionSummary {
    pub execution_id: String,
    /// Owning business directory, if the run was created with one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
    /// Which executor produced the run. Live loops always report `Agent`;
    /// persisted records carry their stored executor.
    pub execution_type: ExecutionType,
    pub status: ExecutionStatus,
    pub current_iteration: u32,
    pub tool_call_count: u32,
    pub start_time: i64,
    pub end_time: Option<i64>,
    pub error: Option<String>,
    pub parent_execution_id: Option<String>,
    /// The run this run was rerun from, when created through rerun.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rerun_of: Option<String>,
    /// Agent definition this run belongs to. Present for live runs and for
    /// persisted records that carry it, so definition filtering works
    /// without consulting the live registry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub definition_id: Option<String>,
    /// Business version of the definition this run is pinned to, when it
    /// was started against a snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub definition_version: Option<String>,
    /// Conversation shape of a chat session, absent for agent runs and for
    /// chat records that have not served a turn yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_shape: Option<wf_types::conversation::SessionShape>,
}

/// Execution summaries, optionally filtered.
pub async fn summaries(
    ctx: &ApiContext,
    filter: Option<&AgentExecutionFilter>,
) -> ApiResult<Vec<AgentExecutionSummary>> {
    let mut records = live_records(ctx, filter).await;
    let storage_options = filter.map(|f| AgentExecutionListOptions {
        status_filter: f.status.as_ref().map(|s| s.as_str().to_string()),
        definition_id_filter: f.agent_id.clone(),
        execution_type_filter: f.execution_type.as_ref().map(|t| t.as_str().to_string()),
        started_from: f.started_from,
        started_to: f.started_to,
        directory_filter: f.directory.clone(),
        ..AgentExecutionListOptions::default()
    });
    let persisted = ctx
        .storage
        .agent_execution
        .list(storage_options)
        .await
        .unwrap_or_default();
    for record in persisted {
        if records
            .iter()
            .any(|r: &AgentExecutionSummary| r.execution_id == record.id)
        {
            continue;
        }
        let parent_execution_id = record
            .hierarchy
            .as_ref()
            .and_then(|h| h.parent_execution_id())
            .map(|p| p.to_string());
        let definition_id = {
            let raw = record.definition_id.to_string();
            if raw.is_empty() {
                None
            } else {
                Some(raw)
            }
        };
        records.push(AgentExecutionSummary {
            execution_id: record.id.to_string(),
            execution_type: record.execution_type,
            status: record.status.clone(),
            current_iteration: record.current_iteration,
            tool_call_count: record.tool_call_count,
            start_time: record.started_at,
            end_time: record.completed_at,
            error: record.error.clone(),
            parent_execution_id,
            rerun_of: record.rerun_of.clone().map(|id| id.to_string()),
            definition_id,
            definition_version: record.definition_version.clone(),
            directory: record.directory.clone(),
            session_shape: record
                .context
                .as_ref()
                .and_then(|context| context.session_shape),
        });
    }
    records.sort_by_key(|r| std::cmp::Reverse(r.start_time));

    if let Some(filter) = filter {
        let wanted = filter.directory.as_deref();
        records.retain(|r| {
            if !crate::entity::execution::owner_visible(r.directory.as_deref(), wanted) {
                return false;
            }
            if let Some(execution_type) = &filter.execution_type {
                if &r.execution_type != execution_type {
                    return false;
                }
            }
            if let Some(status) = &filter.status {
                if &r.status != status {
                    return false;
                }
            }
            if let Some(agent_id) = &filter.agent_id {
                if r.definition_id.as_deref() != Some(agent_id.as_str()) {
                    return false;
                }
            }
            if let Some(from) = filter.started_from {
                if r.start_time < from {
                    return false;
                }
            }
            if let Some(to) = filter.started_to {
                if r.start_time > to {
                    return false;
                }
            }
            if let Some(shape) = &filter.session_shape {
                if r.session_shape.as_ref() != Some(shape) {
                    return false;
                }
            }
            true
        });
    }

    Ok(records)
}

/// Number of executions matching a filter (live merged with persisted,
// deduplicated by execution id).
pub async fn count_filtered(
    ctx: &ApiContext,
    filter: Option<&AgentExecutionFilter>,
) -> ApiResult<usize> {
    Ok(summaries(ctx, filter).await?.len())
}

/// Status of one execution, or `None` when unknown.
pub async fn get_status(
    ctx: &ApiContext,
    agent_loop_id: &str,
) -> ApiResult<Option<ExecutionStatus>> {
    if let Some(entity) = ctx.agent_loop(agent_loop_id) {
        let status: ExecutionStatus = entity.state.read().await.status().into();
        return Ok(Some(status));
    }
    if let Some(record) = ctx.storage.agent_execution.load(agent_loop_id).await? {
        return Ok(Some(record.status));
    }
    Ok(None)
}

pub async fn running(ctx: &ApiContext) -> ApiResult<Vec<AgentExecutionSummary>> {
    list_by_status(ctx, ExecutionStatus::Running).await
}

pub async fn paused(ctx: &ApiContext) -> ApiResult<Vec<AgentExecutionSummary>> {
    list_by_status(ctx, ExecutionStatus::Paused).await
}

pub async fn completed(ctx: &ApiContext) -> ApiResult<Vec<AgentExecutionSummary>> {
    list_by_status(ctx, ExecutionStatus::Completed).await
}

pub async fn failed(ctx: &ApiContext) -> ApiResult<Vec<AgentExecutionSummary>> {
    list_by_status(ctx, ExecutionStatus::Failed).await
}

/// Aggregated statistics.
pub async fn execution_statistics(ctx: &ApiContext) -> ApiResult<AgentExecutionStatistics> {
    let summaries = crate::agent::agent_loop_registry::summaries(ctx, None).await?;
    Ok(crate::agent::agent_loop_registry::aggregate_execution_statistics(&summaries))
}

/// Whether an execution exists (live or persisted).
pub async fn has(ctx: &ApiContext, agent_loop_id: &str) -> ApiResult<bool> {
    Ok(ctx
        .agent_loops
        .has(&wf_types::Id::from(agent_loop_id.to_string()))
        || ctx
            .storage
            .agent_execution
            .load(agent_loop_id)
            .await?
            .is_some())
}

/// Number of known executions (live + persisted).
/// Total number of distinct executions (live registries plus persisted
/// records, deduplicated by execution id so the two sources are not
/// double-counted).
pub async fn count(ctx: &ApiContext) -> ApiResult<usize> {
    count_filtered(ctx, None).await
}

/// Counts by status across all known executions.
pub async fn status_statistics(ctx: &ApiContext) -> ApiResult<AgentLoopStatistics> {
    crate::agent::agent_loop_registry::statistics(ctx).await
}

async fn live_records(
    ctx: &ApiContext,
    filter: Option<&AgentExecutionFilter>,
) -> Vec<AgentExecutionSummary> {
    // Live loops always run the agent executor: an executor filter for
    // anything else excludes every live record up front. Live loops never
    // carry a session shape either, so a shape filter excludes them too.
    if let Some(execution_type) = filter.and_then(|f| f.execution_type.as_ref()) {
        if *execution_type != ExecutionType::Agent {
            return Vec::new();
        }
    }
    if filter.and_then(|f| f.session_shape.as_ref()).is_some() {
        return Vec::new();
    }
    let mut records = Vec::new();
    for id in ctx.agent_loops.get_all_ids() {
        if let Some(entity) = ctx.agent_loop(&id.to_string()) {
            let state = entity.state.read().await;
            records.push(AgentExecutionSummary {
                execution_id: id.to_string(),
                execution_type: ExecutionType::Agent,
                status: state.status().into(),
                current_iteration: state.current_iteration(),
                tool_call_count: state.tool_call_count(),
                start_time: state.start_time(),
                end_time: state.end_time(),
                error: state.error().map(String::from),
                parent_execution_id: entity.parent_execution_id().map(|p| p.to_string()),
                rerun_of: None,
                definition_id: Some(entity.definition_id().to_string()),
                definition_version: entity.definition_version().map(str::to_string),
                directory: entity.directory(),
                session_shape: None,
            });
        }
    }
    records
}

async fn list_by_status(
    ctx: &ApiContext,
    status: ExecutionStatus,
) -> ApiResult<Vec<AgentExecutionSummary>> {
    summaries(
        ctx,
        Some(&AgentExecutionFilter {
            status: Some(status),
            ..AgentExecutionFilter::default()
        }),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_agent::entity::AgentLoopEntity;
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;
    use wf_types::Id;

    fn make_ctx() -> Arc<ApiContext> {
        Arc::new(ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        ))
    }

    async fn register_loop(ctx: &ApiContext, id: &str, status: ExecutionStatus) {
        let entity = Arc::new(
            AgentLoopEntity::new(Id::from(id.to_string()))
                .with_definition_id(Id::from("agent-def-1".to_string())),
        );
        {
            let mut state = entity.state.write().await;
            match status {
                ExecutionStatus::Running => state.start().unwrap(),
                ExecutionStatus::Completed => {
                    state.start().unwrap();
                    state.start_iteration();
                    state.record_tool_call("search", 50, true);
                    state.end_iteration();
                    state.complete().unwrap();
                }
                ExecutionStatus::Failed => {
                    state.start().unwrap();
                    state.fail("boom".to_string()).unwrap();
                }
                _ => {}
            }
        }
        let _ = ctx.agent_loops.register(entity);
    }

    #[tokio::test]
    async fn summaries_and_filtering() {
        let ctx = make_ctx();
        register_loop(&ctx, "run-1", ExecutionStatus::Completed).await;
        register_loop(&ctx, "run-2", ExecutionStatus::Running).await;
        register_loop(&ctx, "run-3", ExecutionStatus::Failed).await;

        let all = summaries(&ctx, None).await.unwrap();
        assert_eq!(all.len(), 3);

        let running = running(&ctx).await.unwrap();
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].execution_id, "run-2");

        let by_agent = summaries(
            &ctx,
            Some(&AgentExecutionFilter {
                agent_id: Some("agent-def-1".to_string()),
                ..AgentExecutionFilter::default()
            }),
        )
        .await
        .unwrap();
        assert_eq!(by_agent.len(), 3);

        let status = get_status(&ctx, "run-1").await.unwrap().unwrap();
        assert_eq!(status, ExecutionStatus::Completed);
        assert!(has(&ctx, "run-1").await.unwrap());
        assert_eq!(count(&ctx).await.unwrap(), 3);
    }

    #[tokio::test]
    async fn execution_statistics_query() {
        let ctx = make_ctx();
        register_loop(&ctx, "run-1", ExecutionStatus::Completed).await;
        register_loop(&ctx, "run-2", ExecutionStatus::Failed).await;

        let stats = execution_statistics(&ctx).await.unwrap();
        assert_eq!(stats.total, 2);
        assert_eq!(stats.completed, 1);
        assert_eq!(stats.failed, 1);
        assert_eq!(stats.total_tool_calls, 1);

        let by_status = status_statistics(&ctx).await.unwrap();
        assert_eq!(by_status.total, 2);
        assert_eq!(by_status.by_status.get("completed"), Some(&1));
    }
}
