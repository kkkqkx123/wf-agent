//! Cross-engine execution listing.
//!
//! Workflow runs, agent loop runs and chat sessions share one id space but
//! live in separate stores with separate list endpoints. This module merges
//! the sides into a single time-ordered view so callers that do not care
//! which engine owns a run (overview pages, log tailing, artifact scans)
//! issue one query instead of two.
//!
//! The merge is in memory over the engine listings, newest first. Page
//! slicing happens here on the merged order with one extra item kept to
//! report whether a following page exists.
//!
//! The workflow side reads persisted records, matching the workflow list
//! endpoint; a live workflow run appears once its record is written. The
//! agent side merges live loops with persisted records, so live agent runs
//! are always present. Chat sessions are persisted `agent_execution` rows
//! whose executor is `Chat`; they surface with their real type instead of
//! being filed under the agent loop.

use serde::Serialize;
use wf_types::execution::ExecutionType;
use wf_types::ExecutionStatus;

use crate::agent::agent_execution_registry;
use crate::infra::context::ApiContext;
use crate::infra::error::ApiResult;

/// Cross-engine filter for the unified listing.
#[derive(Debug, Clone, Default)]
pub struct UnifiedExecutionFilter {
    pub status: Option<ExecutionStatus>,
    pub execution_type: Option<ExecutionType>,
    /// Definition the runs belong to: a workflow id for workflow runs, an
    /// agent definition id for agent and chat runs.
    pub definition_id: Option<String>,
    /// Inclusive lower bound on the execution start time (ms epoch).
    pub started_from: Option<i64>,
    /// Inclusive upper bound on the execution start time (ms epoch).
    pub started_to: Option<i64>,
    /// Owning business directory the request is scoped to. `Some` keeps
    /// only runs stamped with that directory; `None` (directory-less
    /// request) keeps only unowned runs.
    pub directory: Option<String>,
    /// Conversation shape of a chat session. Only meaningful together with
    /// a chat executor; other executors never carry a shape.
    pub session_shape: Option<wf_types::conversation::SessionShape>,
}

/// One run in the unified listing, regardless of owning engine.
#[derive(Debug, Clone, Serialize)]
pub struct UnifiedExecutionSummary {
    pub execution_id: String,
    pub execution_type: ExecutionType,
    pub status: ExecutionStatus,
    pub start_time: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_time: Option<i64>,
    /// Workflow id for workflow runs, agent definition id for agent runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub definition_id: Option<String>,
    /// The definition version the run was pinned to, when it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The run this run was rerun from, when created through rerun.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rerun_of: Option<String>,
    /// Debug marker for direct subworkflow runs. Metadata only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub debug: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_execution_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Conversation shape of a chat session; absent for other executors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_shape: Option<wf_types::conversation::SessionShape>,
}

/// Merge workflow and agent listings newest-first, then slice one page.
///
/// Returns the page items plus whether a following page exists. `limit` is
/// the requested page size and `offset` counts from the newest run; the
/// caller fetches `limit + 1` worth of merged order by slicing here.
pub async fn list_unified(
    ctx: &ApiContext,
    filter: Option<&UnifiedExecutionFilter>,
    limit: usize,
    offset: usize,
) -> ApiResult<(Vec<UnifiedExecutionSummary>, bool)> {
    let mut merged: Vec<UnifiedExecutionSummary> = Vec::new();

    let wants_workflow = filter
        .and_then(|f| f.execution_type)
        .is_none_or(|t| t == ExecutionType::Workflow);
    if wants_workflow {
        let options = filter.map(|f| crate::WorkflowExecutionListOptions {
            status_filter: f.status.as_ref().map(|s| s.as_str().to_string()),
            workflow_id_filter: f.definition_id.clone(),
            started_from: f.started_from,
            started_to: f.started_to,
            order_desc: Some(true),
            directory_filter: f.directory.clone(),
            ..crate::WorkflowExecutionListOptions::default()
        });
        let mut records = crate::workflow::execution::list_executions(ctx, options).await?;
        let wanted = filter.as_ref().and_then(|f| f.directory.as_deref());
        records.retain(|record| {
            crate::entity::execution::owner_visible(record.directory.as_deref(), wanted)
        });
        for record in records {
            merged.push(UnifiedExecutionSummary {
                execution_id: record.id.to_string(),
                execution_type: ExecutionType::Workflow,
                status: record.status.clone(),
                start_time: record.started_at,
                end_time: record.completed_at,
                definition_id: Some(record.workflow_id.to_string()),
                version: record.workflow_version.clone(),
                rerun_of: record.rerun_of.clone().map(|id| id.to_string()),
                debug: record.debug,
                parent_execution_id: record
                    .hierarchy
                    .as_ref()
                    .and_then(|h| h.parent_execution_id())
                    .map(|p| p.to_string()),
                error: record.error.clone(),
                session_shape: None,
            });
        }
    }

    let wants_agent_or_chat = filter
        .and_then(|f| f.execution_type)
        .is_none_or(|t| t == ExecutionType::Agent || t == ExecutionType::Chat);
    if wants_agent_or_chat {
        let agent_filter = filter.map(|f| agent_execution_registry::AgentExecutionFilter {
            status: f.status.clone(),
            execution_type: f.execution_type,
            agent_id: f.definition_id.clone(),
            started_from: f.started_from,
            started_to: f.started_to,
            directory: f.directory.clone(),
            session_shape: f.session_shape,
        });
        let summaries = agent_execution_registry::summaries(ctx, agent_filter.as_ref()).await?;
        for summary in summaries {
            merged.push(UnifiedExecutionSummary {
                execution_id: summary.execution_id,
                execution_type: summary.execution_type,
                status: summary.status,
                start_time: summary.start_time,
                end_time: summary.end_time,
                definition_id: summary.definition_id,
                version: None,
                rerun_of: summary.rerun_of,
                debug: None,
                parent_execution_id: summary.parent_execution_id,
                error: summary.error,
                session_shape: summary.session_shape,
            });
        }
    }

    merged.sort_by(|a, b| {
        b.start_time
            .cmp(&a.start_time)
            .then_with(|| a.execution_id.cmp(&b.execution_id))
    });

    if let Some(filter) = filter {
        merged.retain(|r| {
            if let Some(status) = &filter.status {
                if &r.status != status {
                    return false;
                }
            }
            if let Some(definition_id) = &filter.definition_id {
                if r.definition_id.as_deref() != Some(definition_id.as_str()) {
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

    // One item past the page tells whether a following page exists. The page
    // size may be "take everything", so the extra item is added without
    // wrapping: a wrapped addition would read as a zero-length page and drop
    // every row.
    let page: Vec<UnifiedExecutionSummary> = merged
        .into_iter()
        .skip(offset)
        .take(limit.saturating_add(1))
        .collect();
    let has_more = page.len() > limit;
    let mut page = page;
    page.truncate(limit);
    Ok((page, has_more))
}

/// Whether an executor supports rerun. Only workflow executions rerun in
/// place; agent loops fork instead. The unified rerun route and every
/// frontend control share this predicate so the capability is declared once.
pub fn supports_rerun(execution_type: ExecutionType) -> bool {
    matches!(execution_type, ExecutionType::Workflow)
}

/// Rejection hint for executors without rerun support.
pub fn rerun_unsupported_hint() -> &'static str {
    "rerun is only supported for workflow executions; fork the agent loop instead"
}

/// Count runs matching a filter across both engines.
pub async fn count_unified(
    ctx: &ApiContext,
    filter: Option<&UnifiedExecutionFilter>,
) -> ApiResult<usize> {
    let wants_workflow = filter
        .and_then(|f| f.execution_type)
        .is_none_or(|t| t == ExecutionType::Workflow);
    let wants_agent_or_chat = filter
        .and_then(|f| f.execution_type)
        .is_none_or(|t| t == ExecutionType::Agent || t == ExecutionType::Chat);
    if filter.and_then(|f| f.definition_id.as_deref()).is_some() {
        let (page, _) = list_unified(ctx, filter, usize::MAX, 0).await?;
        return Ok(page.len());
    }
    let mut total = 0usize;
    if wants_workflow {
        let options = filter.map(|f| crate::WorkflowExecutionListOptions {
            status_filter: f.status.as_ref().map(|s| s.as_str().to_string()),
            workflow_id_filter: f.definition_id.clone(),
            started_from: f.started_from,
            started_to: f.started_to,
            order_desc: Some(true),
            directory_filter: f.directory.clone(),
            ..crate::WorkflowExecutionListOptions::default()
        });
        total += crate::workflow::execution::count_executions(ctx, options).await? as usize;
    }
    if wants_agent_or_chat {
        let agent_filter = filter.map(|f| agent_execution_registry::AgentExecutionFilter {
            status: f.status.clone(),
            execution_type: f.execution_type,
            agent_id: f.definition_id.clone(),
            started_from: f.started_from,
            started_to: f.started_to,
            directory: f.directory.clone(),
            session_shape: f.session_shape,
        });
        total += agent_execution_registry::count_filtered(ctx, agent_filter.as_ref()).await?;
    }
    Ok(total)
}

/// One execution with its real executor attached, for the unified detail
/// route. The transcript is not embedded: a chat detail carries the session
/// id as `execution_id`, and the caller reads its messages through the
/// existing conversation endpoint.
#[derive(Debug, Clone, Serialize)]
pub struct UnifiedExecutionDetail {
    pub execution_id: String,
    pub execution_type: ExecutionType,
    pub status: ExecutionStatus,
    pub start_time: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_time: Option<i64>,
    /// Workflow id for workflow runs, agent definition id for agent runs,
    /// `@chat` for chat sessions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub definition_id: Option<String>,
    /// The definition version the run was pinned to, when it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The run this run was rerun from, when created through rerun.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rerun_of: Option<String>,
    /// Debug marker for direct subworkflow runs. Metadata only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub debug: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_execution_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Conversation shape of a chat session; absent for other executors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_shape: Option<wf_types::conversation::SessionShape>,
    /// The owning engine's raw record.
    pub record: serde_json::Value,
}

/// Remove server-local spill pointers from a serialized agent record.
/// The truncation marker stays (clients need the signal); the path is
/// only resolvable on the machine that ran the tool, so it must never
/// cross the API boundary in structured form. Full text stays readable
/// through the spill download endpoint. Payload-embedded path aliases are
/// stripped the same way; only markers survive.
fn strip_spill_pointers(value: &mut serde_json::Value) {
    let histories = value
        .get_mut("iteration_history")
        .and_then(|history| history.as_array_mut());
    let Some(histories) = histories else {
        return;
    };
    for iteration in histories {
        let Some(calls) = iteration
            .get_mut("tool_calls")
            .and_then(|calls| calls.as_array_mut())
        else {
            continue;
        };
        for call in calls {
            if let Some(object) = call.as_object_mut() {
                object.remove("output_path");
                if let Some(result) = object.get_mut("result") {
                    wf_tools::tool_output::strip_payload_spill_pointers(result);
                }
            }
        }
    }
}

/// Remove payload-embedded server pointers from a single tool result
/// payload before it crosses the API boundary. Truncation markers stay;
/// only path fields are removed. Transport layers call this instead of
/// depending on the tool crate directly.
pub fn strip_payload_pointers(payload: &mut serde_json::Value) {
    wf_tools::tool_output::strip_payload_spill_pointers(payload);
}

/// Load one execution by id across engines, tagged with its real executor.
///
/// Dispatch goes through [`crate::resolve_execution`]: a dual hit is a
/// `Conflict`, an unknown id is `ExecutionNotFound`, and the chat executor
/// needs no special case because chat sessions are `agent_execution` rows.
pub async fn get_unified_detail(ctx: &ApiContext, id: &str) -> ApiResult<UnifiedExecutionDetail> {
    match crate::resolve_execution(ctx, id).await? {
        crate::ExecutionDomain::Workflow => {
            let record = crate::workflow::execution::get_execution(ctx, id).await?;
            Ok(UnifiedExecutionDetail {
                execution_id: record.id.to_string(),
                execution_type: ExecutionType::Workflow,
                status: record.status.clone(),
                start_time: record.started_at,
                end_time: record.completed_at,
                definition_id: Some(record.workflow_id.to_string()),
                version: record.workflow_version.clone(),
                rerun_of: record.rerun_of.clone().map(|r| r.to_string()),
                debug: record.debug,
                parent_execution_id: record
                    .hierarchy
                    .as_ref()
                    .and_then(|h| h.parent_execution_id())
                    .map(|p| p.to_string()),
                error: record.error.clone(),
                session_shape: None,
                record: serde_json::to_value(&record)?,
            })
        }

        crate::ExecutionDomain::AgentLoop => {
            let record = crate::agent::get_agent_execution(&ctx.storage, id).await?;
            Ok(UnifiedExecutionDetail {
                execution_id: record.id.to_string(),
                execution_type: record.execution_type,
                status: record.status.clone(),
                start_time: record.started_at,
                end_time: record.completed_at,
                definition_id: Some(record.definition_id.to_string()),
                version: None,
                rerun_of: record.rerun_of.clone().map(|r| r.to_string()),
                debug: None,
                parent_execution_id: record
                    .hierarchy
                    .as_ref()
                    .and_then(|h| h.parent_execution_id())
                    .map(|p| p.to_string()),
                error: record.error.clone(),
                session_shape: record
                    .context
                    .as_ref()
                    .and_then(|context| context.session_shape),
                record: {
                    let mut record = serde_json::to_value(&record)?;
                    strip_spill_pointers(&mut record);
                    record
                },
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::adapter::base::BaseStorageAdapter;
    use wf_storage::context::StorageContext;

    fn make_ctx() -> Arc<ApiContext> {
        Arc::new(ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        ))
    }

    async fn save_workflow(ctx: &ApiContext, id: &str, started_at: i64) {
        let record = wf_types::WorkflowExecution {
            id: wf_types::Id::from(id.to_string()),
            workflow_id: wf_types::Id::from("wf-1".to_string()),
            workflow_version: None,
            status: ExecutionStatus::Completed,
            current_node_id: None,
            graph: None,
            variables: None,
            input: None,
            output: None,
            node_results: None,
            errors: None,
            started_at,
            completed_at: Some(started_at + 1),
            error: None,
            execution_type: None,
            fork_join_context: None,
            hierarchy: None,

            rerun_of: None,
            debug: None,

            directory: None,
        };
        ctx.storage.workflow_execution.save(&record).await.unwrap();
    }

    async fn save_agent(ctx: &ApiContext, id: &str, started_at: i64) {
        save_agent_as(
            ctx,
            id,
            wf_types::execution::ExecutionType::Agent,
            started_at,
        )
        .await;
    }

    async fn save_chat_with_shape(
        ctx: &ApiContext,
        id: &str,
        shape: wf_types::conversation::SessionShape,
        started_at: i64,
    ) {
        let record = wf_types::AgentExecution {
            definition_version: None,
            id: wf_types::Id::from(id.to_string()),
            definition_id: wf_types::Id::from("agent-1".to_string()),
            execution_type: wf_types::execution::ExecutionType::Chat,
            status: ExecutionStatus::Running,
            current_iteration: 0,
            tool_call_count: 0,
            iteration_history: None,
            started_at,
            completed_at: None,
            error: None,
            context: Some(wf_types::agent_execution::AgentRuntimeConfig {
                session_shape: Some(shape),
                ..Default::default()
            }),
            loop_config: None,
            permanently_failed_tools: None,
            hierarchy: None,

            rerun_of: None,

            directory: None,
        };
        ctx.storage.agent_execution.save(&record).await.unwrap();
    }

    async fn save_agent_as(
        ctx: &ApiContext,
        id: &str,
        execution_type: wf_types::execution::ExecutionType,
        started_at: i64,
    ) {
        let record = wf_types::AgentExecution {
            definition_version: None,
            id: wf_types::Id::from(id.to_string()),
            definition_id: wf_types::Id::from("agent-1".to_string()),
            execution_type,
            status: ExecutionStatus::Running,
            current_iteration: 0,
            tool_call_count: 0,
            iteration_history: None,
            started_at,
            completed_at: None,
            error: None,
            context: None,
            loop_config: None,
            permanently_failed_tools: None,
            hierarchy: None,

            rerun_of: None,

            directory: None,
        };
        ctx.storage.agent_execution.save(&record).await.unwrap();
    }

    #[tokio::test]
    async fn merges_both_engines_newest_first() {
        let ctx = make_ctx();
        save_workflow(&ctx, "wf-run-1", 10).await;
        save_agent(&ctx, "agent-run-1", 20).await;

        let (page, has_more) = list_unified(&ctx, None, 10, 0).await.unwrap();
        assert!(!has_more);
        assert_eq!(page.len(), 2);
        assert_eq!(page[0].execution_id, "agent-run-1");
        assert_eq!(page[1].execution_id, "wf-run-1");
    }

    #[tokio::test]
    async fn chat_sessions_keep_their_own_type() {
        let ctx = make_ctx();
        save_agent(&ctx, "agent-run-1", 20).await;
        save_agent_as(
            &ctx,
            "chat-session-1",
            wf_types::execution::ExecutionType::Chat,
            30,
        )
        .await;

        let (page, _) = list_unified(&ctx, None, 10, 0).await.unwrap();
        assert_eq!(page.len(), 2);
        assert_eq!(page[0].execution_id, "chat-session-1");
        assert_eq!(
            page[0].execution_type,
            wf_types::execution::ExecutionType::Chat
        );
        assert_eq!(
            page[1].execution_type,
            wf_types::execution::ExecutionType::Agent
        );

        let chat_only = UnifiedExecutionFilter {
            execution_type: Some(wf_types::execution::ExecutionType::Chat),
            ..UnifiedExecutionFilter::default()
        };
        let (page, _) = list_unified(&ctx, Some(&chat_only), 10, 0).await.unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].execution_id, "chat-session-1");

        let agent_only = UnifiedExecutionFilter {
            execution_type: Some(wf_types::execution::ExecutionType::Agent),
            ..UnifiedExecutionFilter::default()
        };
        let (page, _) = list_unified(&ctx, Some(&agent_only), 10, 0).await.unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].execution_id, "agent-run-1");
    }

    #[tokio::test]
    async fn unified_detail_dispatches_by_engine() {
        let ctx = make_ctx();
        save_workflow(&ctx, "wf-run-1", 10).await;
        save_agent_as(
            &ctx,
            "chat-session-1",
            wf_types::execution::ExecutionType::Chat,
            30,
        )
        .await;

        let workflow = get_unified_detail(&ctx, "wf-run-1").await.unwrap();
        assert_eq!(workflow.execution_type, ExecutionType::Workflow);
        assert_eq!(workflow.definition_id.as_deref(), Some("wf-1"));

        let chat = get_unified_detail(&ctx, "chat-session-1").await.unwrap();
        assert_eq!(
            chat.execution_type,
            wf_types::execution::ExecutionType::Chat
        );

        assert!(get_unified_detail(&ctx, "missing").await.is_err());
    }

    #[tokio::test]
    async fn filters_by_engine_and_status() {
        let ctx = make_ctx();
        save_workflow(&ctx, "wf-run-1", 10).await;
        save_agent(&ctx, "agent-run-1", 20).await;

        let by_type = UnifiedExecutionFilter {
            execution_type: Some(ExecutionType::Workflow),
            ..UnifiedExecutionFilter::default()
        };
        let (page, _) = list_unified(&ctx, Some(&by_type), 10, 0).await.unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].execution_id, "wf-run-1");

        let by_status = UnifiedExecutionFilter {
            status: Some(ExecutionStatus::Running),
            ..UnifiedExecutionFilter::default()
        };
        let (page, _) = list_unified(&ctx, Some(&by_status), 10, 0).await.unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].execution_id, "agent-run-1");
    }

    #[tokio::test]
    async fn pages_with_has_more() {
        let ctx = make_ctx();
        save_workflow(&ctx, "wf-run-1", 10).await;
        save_agent(&ctx, "agent-run-1", 20).await;

        let (first, has_more) = list_unified(&ctx, None, 1, 0).await.unwrap();
        assert!(has_more);
        assert_eq!(first.len(), 1);
        let (second, has_more) = list_unified(&ctx, None, 1, 1).await.unwrap();
        assert!(!has_more);
        assert_eq!(second.len(), 1);
        assert_ne!(first[0].execution_id, second[0].execution_id);
    }

    /// The count reads the whole merged list, so its page size has to be one
    /// that adding the extra item to cannot wrap.
    #[tokio::test]
    async fn counts_every_run() {
        let ctx = make_ctx();
        save_workflow(&ctx, "wf-run-1", 10).await;
        save_agent(&ctx, "agent-run-1", 20).await;

        assert_eq!(count_unified(&ctx, None).await.unwrap(), 2);
    }

    #[tokio::test]
    async fn filters_by_definition() {
        let ctx = make_ctx();
        save_workflow(&ctx, "wf-run-1", 10).await;
        save_agent(&ctx, "agent-run-1", 20).await;

        let by_workflow = UnifiedExecutionFilter {
            definition_id: Some("wf-1".to_string()),
            ..UnifiedExecutionFilter::default()
        };
        let (page, _) = list_unified(&ctx, Some(&by_workflow), 10, 0).await.unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].execution_id, "wf-run-1");

        let by_agent = UnifiedExecutionFilter {
            definition_id: Some("agent-1".to_string()),
            ..UnifiedExecutionFilter::default()
        };
        let (page, _) = list_unified(&ctx, Some(&by_agent), 10, 0).await.unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].execution_id, "agent-run-1");

        assert_eq!(count_unified(&ctx, Some(&by_agent)).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn filters_by_session_shape() {
        let ctx = make_ctx();
        save_chat_with_shape(
            &ctx,
            "tree-session-1",
            wf_types::conversation::SessionShape::Tree,
            10,
        )
        .await;
        save_chat_with_shape(
            &ctx,
            "linear-session-1",
            wf_types::conversation::SessionShape::Linear,
            20,
        )
        .await;
        save_agent(&ctx, "agent-run-1", 30).await;

        let tree_only = UnifiedExecutionFilter {
            execution_type: Some(ExecutionType::Chat),
            session_shape: Some(wf_types::conversation::SessionShape::Tree),
            ..UnifiedExecutionFilter::default()
        };
        let (page, _) = list_unified(&ctx, Some(&tree_only), 10, 0).await.unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].execution_id, "tree-session-1");
        assert_eq!(count_unified(&ctx, Some(&tree_only)).await.unwrap(), 1);

        let linear_only = UnifiedExecutionFilter {
            execution_type: Some(ExecutionType::Chat),
            session_shape: Some(wf_types::conversation::SessionShape::Linear),
            ..UnifiedExecutionFilter::default()
        };
        let (page, _) = list_unified(&ctx, Some(&linear_only), 10, 0).await.unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].execution_id, "linear-session-1");
    }
}
