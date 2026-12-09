//! Read-only array browser for live and persisted workflow executions.
//!
//! Message arrays (`__msg_ctx__*`) are engine-owned variables, invisible to
//! the public variable views. These faces expose them for display and anchor
//! targeting: the array list for picking, the full history for rendering.
//! Anchors themselves stay write-only on live executions; a finished run is
//! immutable history with no further model calls to fold for.

use dashmap::DashMap;
use serde_json::Value;
use wf_types::message::anchors::{Anchor, AnchorView, ArraySummary};
use wf_types::message::Message;

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

/// Summaries of every named message array of one execution, sorted by
/// array id. Live executions read the live variable map; finished runs
/// read the persisted snapshot.
pub async fn list_execution_arrays(
    ctx: &ApiContext,
    execution_id: &str,
) -> ApiResult<Vec<ArraySummary>> {
    if let Some(entity) = ctx.workflow_execution(execution_id) {
        return Ok(wf_workflow::message_context::array_summaries(
            entity.variables(),
        ));
    }
    let owned = record_variables(ctx, execution_id).await?;
    Ok(wf_workflow::message_context::array_summaries(&owned))
}

/// Full lossless history of one named array for display: archived plus
/// active messages, deduplicated by id.
pub async fn execution_array_messages(
    ctx: &ApiContext,
    execution_id: &str,
    context_id: &str,
) -> ApiResult<Vec<Message>> {
    if let Some(entity) = ctx.workflow_execution(execution_id) {
        let (history, _) = wf_workflow::message_context::history_with_seqs(
            entity.variables(),
            context_id,
        );
        return Ok(history);
    }
    let owned = record_variables(ctx, execution_id).await?;
    let (history, _) = wf_workflow::message_context::history_with_seqs(&owned, context_id);
    Ok(history)
}

/// Anchors of one execution array with ranges resolved to the message ids
/// surfaces display. Sequence coordinates never leave the backend.
pub async fn list_execution_anchor_views(
    ctx: &ApiContext,
    execution_id: &str,
    context_id: Option<String>,
) -> ApiResult<Vec<AnchorView>> {
    let context_id = context_string(context_id);
    if let Some(entity) = ctx.workflow_execution(execution_id) {
        let variables = entity.variables();
        let (history, seqs) =
            wf_workflow::message_context::history_with_seqs(variables, &context_id);
        let anchors = wf_workflow::message_context::context_anchors(variables, &context_id);
        return Ok(anchor_views(&history, &seqs, &anchors));
    }
    let owned = record_variables(ctx, execution_id).await?;
    let (history, seqs) = wf_workflow::message_context::history_with_seqs(&owned, &context_id);
    let anchors = wf_workflow::message_context::context_anchors(&owned, &context_id);
    Ok(anchor_views(&history, &seqs, &anchors))
}

/// Normalized array id: empty means the default array.
fn context_string(context_id: Option<String>) -> String {
    let id = context_id.unwrap_or_default();
    if id.trim().is_empty() {
        wf_workflow::message_context::DEFAULT_CONTEXT_ID.to_string()
    } else {
        id
    }
}

/// Resolve one anchor list over a history/seq pair into display views.
/// Non-sequence anchors never occur on arrays and are skipped.
pub(crate) fn anchor_views(
    history: &[Message],
    seqs: &[u64],
    anchors: &[Anchor],
) -> Vec<AnchorView> {
    anchors
        .iter()
        .filter_map(|anchor| {
            let (start_seq, end_seq) = anchor.seq_range()?;
            Some(AnchorView {
                anchor: anchor.clone(),
                start_message_id: wf_workflow::message_context::message_id_of_seq(
                    history, seqs, start_seq,
                ),
                end_message_id: wf_workflow::message_context::message_id_of_seq(
                    history, seqs, end_seq,
                ),
            })
        })
        .collect()
}

/// Persisted variable snapshot as a live-shaped map, internals included.
async fn record_variables(
    ctx: &ApiContext,
    execution_id: &str,
) -> ApiResult<DashMap<String, Value>> {
    use wf_storage::adapter::base::BaseStorageAdapter;
    let map = DashMap::new();
    let record = ctx
        .storage
        .workflow_execution
        .load(execution_id)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::execution_not_found(execution_id))?;
    for variable in record.variables.into_iter().flatten() {
        map.insert(variable.name, variable.value);
    }
    Ok(map)
}
