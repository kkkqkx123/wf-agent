//! Manual folding anchors for live workflow execution arrays.
//!
//! Anchors address one named message array (`context_id`, default
//! `current`) of a live execution by stable sequence coordinates. Only
//! live executions accept anchors: a finished run is immutable history
//! with no further model calls to fold for.

use wf_types::message::anchors::Anchor;

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

fn array_id(context_id: Option<String>) -> String {
    let id = context_id.unwrap_or_default();
    if id.trim().is_empty() {
        wf_workflow::message_context::DEFAULT_CONTEXT_ID.to_string()
    } else {
        id
    }
}

/// Anchor the array range to a caller-written summary. The range must
/// exist in the full array history, must not overlap an existing anchor,
/// and the summary must be non-empty. Returns the anchor id.
pub async fn anchor_execution_array(
    ctx: &ApiContext,
    execution_id: &str,
    context_id: Option<String>,
    start_seq: u64,
    end_seq: u64,
    summary: String,
    author: String,
) -> ApiResult<Anchor> {
    let entity = super::lifecycle::live_entity(ctx, execution_id)?;
    let context_id = array_id(context_id);
    let anchor_id = wf_workflow::message_context::anchor_context_range(
        entity.variables(),
        &context_id,
        start_seq,
        end_seq,
        summary,
        author,
    )
    .map_err(ApiError::Validation)?;
    Ok(
        wf_workflow::message_context::context_anchors(entity.variables(), &context_id)
            .into_iter()
            .find(|anchor| anchor.id == anchor_id)
            .ok_or_else(|| {
                ApiError::execution(format!("anchor '{anchor_id}' vanished after write"))
            })?,
    )
}

/// Anchors of one execution array, oldest first.
pub async fn list_execution_anchors(
    ctx: &ApiContext,
    execution_id: &str,
    context_id: Option<String>,
) -> ApiResult<Vec<Anchor>> {
    let entity = super::lifecycle::live_entity(ctx, execution_id)?;
    Ok(wf_workflow::message_context::context_anchors(
        entity.variables(),
        &array_id(context_id),
    ))
}

/// Drop one execution array anchor. History is preserved; the projection
/// falls back to the raw range. Returns whether an anchor was removed.
pub async fn remove_execution_anchor(
    ctx: &ApiContext,
    execution_id: &str,
    context_id: Option<String>,
    anchor_id: &str,
) -> ApiResult<bool> {
    let entity = super::lifecycle::live_entity(ctx, execution_id)?;
    Ok(wf_workflow::message_context::remove_context_anchor(
        entity.variables(),
        &array_id(context_id),
        anchor_id,
    ))
}

/// Anchor the message range of one execution array to a caller-written
/// summary. Surfaces address messages by id: the ids resolve against the
/// full array history, then the range follows the same validation as
/// [`anchor_execution_array`]. Only live executions accept anchors.
pub async fn anchor_execution_messages(
    ctx: &ApiContext,
    execution_id: &str,
    context_id: Option<String>,
    start_message_id: Option<String>,
    end_message_id: String,
    summary: String,
    author: String,
) -> ApiResult<Anchor> {
    let entity = super::lifecycle::live_entity(ctx, execution_id)?;
    let context_id = array_id(context_id);
    let (history, seqs) = wf_workflow::message_context::history_with_seqs(
        entity.variables(),
        &context_id,
    );
    let (start_seq, end_seq) = wf_workflow::message_context::message_seq_range(
        &history,
        &seqs,
        start_message_id.as_deref(),
        &end_message_id,
    )
    .map_err(ApiError::Validation)?;
    anchor_execution_array(
        ctx,
        execution_id,
        Some(context_id),
        start_seq,
        end_seq,
        summary,
        author,
    )
    .await
}
