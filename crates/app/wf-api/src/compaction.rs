//! Manual compaction face for live agent loops.
//!
//! A `/compact` request resolves the live execution handle, drives the
//! engine bound to that instance through `AgentLoopEntity::compact_now_applied`,
//! and returns a stable, serializable summary. The engine owns the decision;
//! the host owns the write-back. No execution state is mutated here beyond
//! the compaction itself, and a missing/terminal loop is a not-found error.

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

/// One manual compaction request.
#[derive(Debug, Clone)]
pub struct CompactParams {
    /// Live agent loop id to compact.
    pub loop_id: String,
    /// Caller-supplied reason recorded in the manual request.
    pub reason: String,
}

/// Serializable result of one manual compaction.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct CompactResult {
    /// Whether a write-back landed. `Noop`/`View` outcomes report `false`
    /// here because their effect is routed through the summary-signal path.
    pub applied: bool,
    /// Outcome kind: `noop`, `view`, `replace` or `error`.
    pub kind: String,
    /// Bound engine name, when the loop carries one.
    pub engine: Option<String>,
    /// Human-readable detail (rejection reason on error).
    pub detail: String,
}

/// Trigger one manual compaction on the live agent loop identified by
/// `params.loop_id`. Unknown ids report `ExecutionNotFound`; a loop without
/// a bound engine reports a validation error (compaction disabled).
pub async fn compact_now(ctx: &ApiContext, params: CompactParams) -> ApiResult<CompactResult> {
    let loop_id = params.loop_id.trim();
    if loop_id.is_empty() {
        return Err(ApiError::Validation(
            "compact requires a loop id".to_string(),
        ));
    }
    let entity = ctx
        .agent_loop(loop_id)
        .ok_or_else(|| ApiError::ExecutionNotFound {
            id: loop_id.to_string(),
        })?;
    let engine = entity
        .compaction_engine_snapshot()
        .0
        .unwrap_or_else(|| "builtin".to_string());
    let reason = if params.reason.trim().is_empty() {
        "manual".to_string()
    } else {
        params.reason
    };
    let outcome = entity.compact_now_applied(&reason).await.ok_or_else(|| {
        ApiError::Validation("no compaction engine is bound to this execution".to_string())
    })?;
    match outcome {
        Ok((outcome, proof)) => {
            let (kind, applied, detail) = match outcome {
                wf_execution_shared::CompactionOutcome::Noop => {
                    ("noop", false, "engine returned no compaction".to_string())
                }
                wf_execution_shared::CompactionOutcome::View(plan) => (
                    "view",
                    false,
                    format!(
                        "view plan emitted ({} items, {} freed tokens)",
                        plan.items.len(),
                        plan.freed_tokens
                    ),
                ),
                wf_execution_shared::CompactionOutcome::Replace(_) => {
                    let reclaim = proof
                        .map(|p| p.old_tokens.saturating_sub(p.new_tokens))
                        .unwrap_or(0);
                    (
                        "replace",
                        true,
                        format!("destructive replacement applied; reclaimed {reclaim} tokens"),
                    )
                }
            };
            Ok(CompactResult {
                applied,
                kind: kind.to_string(),
                engine: Some(engine),
                detail,
            })
        }
        Err(e) => Ok(CompactResult {
            applied: false,
            kind: "error".to_string(),
            engine: Some(engine),
            detail: e.to_string(),
        }),
    }
}

/// Anchor the sequence range of a live agent loop to a caller-written
/// summary. The range must exist, must not overlap an existing anchor,
/// and the summary must be non-empty. Returns the stored anchor.
pub async fn anchor_loop_range(
    ctx: &ApiContext,
    loop_id: &str,
    start_seq: u64,
    end_seq: u64,
    summary: String,
    author: String,
) -> ApiResult<wf_types::message::anchors::Anchor> {
    let entity = ctx
        .agent_loop(loop_id.trim())
        .ok_or_else(|| ApiError::ExecutionNotFound {
            id: loop_id.to_string(),
        })?;
    let anchor_id = {
        let mut session = entity.conversation().write().await;
        session
            .anchor_range(start_seq, end_seq, summary, author)
            .map_err(ApiError::Validation)?
    };
    list_loop_anchors(ctx, loop_id)
        .await?
        .into_iter()
        .find(|anchor| anchor.id == anchor_id)
        .ok_or_else(|| ApiError::execution(format!("anchor '{anchor_id}' vanished after write")))
}

/// Anchors of a live agent loop, oldest first.
pub async fn list_loop_anchors(
    ctx: &ApiContext,
    loop_id: &str,
) -> ApiResult<Vec<wf_types::message::anchors::Anchor>> {
    let entity = ctx
        .agent_loop(loop_id.trim())
        .ok_or_else(|| ApiError::ExecutionNotFound {
            id: loop_id.to_string(),
        })?;
    let anchors = entity.conversation().read().await.anchors().to_vec();
    Ok(anchors)
}

/// Drop one anchor of a live agent loop. History is untouched; the
/// projection falls back to the raw range. Returns whether an anchor was
/// removed.
pub async fn remove_loop_anchor(
    ctx: &ApiContext,
    loop_id: &str,
    anchor_id: &str,
) -> ApiResult<bool> {
    let entity = ctx
        .agent_loop(loop_id.trim())
        .ok_or_else(|| ApiError::ExecutionNotFound {
            id: loop_id.to_string(),
        })?;
    let removed = entity
        .conversation()
        .write()
        .await
        .remove_anchor(anchor_id);
    Ok(removed)
}

/// Anchor the message range of a live agent loop to a caller-written
/// summary. Surfaces address messages by id and never see sequence
/// coordinates: the ids resolve against the live session, then the range
/// follows the same validation as [`anchor_loop_range`].
pub async fn anchor_loop_messages(
    ctx: &ApiContext,
    loop_id: &str,
    start_message_id: Option<String>,
    end_message_id: String,
    summary: String,
    author: String,
) -> ApiResult<wf_types::message::anchors::Anchor> {
    let entity = ctx
        .agent_loop(loop_id.trim())
        .ok_or_else(|| ApiError::ExecutionNotFound {
            id: loop_id.to_string(),
        })?;
    let (start_seq, end_seq) = {
        let session = entity.conversation().read().await;
        session
            .message_seq_range(start_message_id.as_deref(), &end_message_id)
            .map_err(ApiError::Validation)?
    };
    anchor_loop_range(ctx, loop_id, start_seq, end_seq, summary, author).await
}

/// Anchors of a live agent loop with ranges resolved to the message ids
/// surfaces display. Sequence coordinates never leave the backend.
pub async fn list_loop_anchor_views(
    ctx: &ApiContext,
    loop_id: &str,
) -> ApiResult<Vec<wf_types::message::anchors::AnchorView>> {
    use wf_types::message::anchors::AnchorView;
    let entity = ctx
        .agent_loop(loop_id.trim())
        .ok_or_else(|| ApiError::ExecutionNotFound {
            id: loop_id.to_string(),
        })?;
    let session = entity.conversation().read().await;
    Ok(session
        .anchors()
        .iter()
        .filter_map(|anchor| {
            let (start_seq, end_seq) = anchor.seq_range()?;
            Some(AnchorView {
                anchor: anchor.clone(),
                start_message_id: session.message_id_of_seq(start_seq),
                end_message_id: session.message_id_of_seq(end_seq),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use wf_agent::entity::AgentLoopEntity;
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;
    use wf_types::message::{Message, MessageContentValue, MessageRole};

    use super::*;
    use crate::infra::context::ApiContext;

    fn message(id: &str, body: &str) -> Message {
        Message {
            id: id.to_string(),
            role: MessageRole::User,
            content: MessageContentValue::Text(body.to_string()),
            timestamp: 1,
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }
    }

    async fn live_loop() -> (Arc<ApiContext>, Arc<AgentLoopEntity>) {
        let ctx = Arc::new(ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        ));
        let entity = Arc::new(AgentLoopEntity::new(wf_types::Id::from(
            "loop-anchors".to_string(),
        )));
        {
            let mut session = entity.conversation().write().await;
            session.add_message(message("m1", "one"));
            session.add_message(message("m2", "two"));
            session.add_message(message("m3", "three"));
        }
        let _ = ctx.agent_loops.register(entity.clone());
        (ctx, entity)
    }

    #[tokio::test]
    async fn message_ids_anchor_and_list_with_views() {
        let (ctx, _entity) = live_loop().await;
        assert!(anchor_loop_messages(
            &ctx,
            "loop-anchors",
            None,
            "missing".to_string(),
            "x".to_string(),
            "t".to_string(),
        )
        .await
        .is_err());
        let anchor = anchor_loop_messages(
            &ctx,
            "loop-anchors",
            Some("m1".to_string()),
            "m2".to_string(),
            "head settled".to_string(),
            "tester".to_string(),
        )
        .await
        .expect("anchor created");
        assert!(matches!(
            anchor.position,
            wf_types::message::anchors::AnchorPosition::SeqRange {
                start_seq: 0,
                end_seq: 1
            }
        ));
        let views = list_loop_anchor_views(&ctx, "loop-anchors")
            .await
            .expect("views listed");
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].anchor.id, anchor.id);
        assert_eq!(views[0].start_message_id.as_deref(), Some("m1"));
        assert_eq!(views[0].end_message_id.as_deref(), Some("m2"));
        assert!(remove_loop_anchor(&ctx, "loop-anchors", &anchor.id)
            .await
            .expect("anchor removed"));
        assert!(list_loop_anchor_views(&ctx, "loop-anchors")
            .await
            .expect("views listed")
            .is_empty());
    }
}
