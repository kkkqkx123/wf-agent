//! Manual compaction face for live agent loops.
//!
//! A `/compact` request resolves the live execution handle, drives the
//! engine bound to that instance, and returns a stable, serializable
//! summary. The engine owns the decision; the host owns the write-back.
//! `Replace` applies synchronously; `View` emits a forced signal and
//! settles until the version advances, so callers never see an accepted
//! but invisible result.

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};
use wf_execution_shared::types::ExecutionEntity;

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
    /// Whether a write-back landed.
    pub applied: bool,
    /// Outcome kind: `noop`, `view`, `replace` or `error`.
    pub kind: String,
    /// Bound engine name, when the loop carries one.
    pub engine: Option<String>,
    /// Human-readable detail (rejection reason on error).
    pub detail: String,
    /// Fold segment ids pruned by the write-back, for notification.
    #[serde(default)]
    pub pruned_anchors: Vec<String>,
    /// Projected tokens before the write-back, when measured.
    #[serde(default)]
    pub tokens_before: Option<u64>,
    /// Projected tokens after the write-back, when measured.
    #[serde(default)]
    pub tokens_after: Option<u64>,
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
        Ok((outcome, proof, pruned)) => match outcome {
            wf_execution_shared::CompactionOutcome::Noop => Ok(CompactResult {
                applied: false,
                kind: "noop".to_string(),
                engine: Some(engine),
                detail: "engine returned no compaction".to_string(),
                pruned_anchors: Vec::new(),
                tokens_before: None,
                tokens_after: None,
            }),
            wf_execution_shared::CompactionOutcome::Replace(_) => {
                let (before, after) = proof
                    .map(|p| (p.old_tokens, p.new_tokens))
                    .map(|(b, a)| (Some(b), Some(a)))
                    .unwrap_or((None, None));
                let reclaimed = match (before, after) {
                    (Some(b), Some(a)) => b.saturating_sub(a),
                    _ => 0,
                };
                Ok(CompactResult {
                    applied: true,
                    kind: "replace".to_string(),
                    engine: Some(engine),
                    detail: format!(
                        "destructive replacement applied; reclaimed {reclaimed} tokens; pruned {} segments",
                        pruned.len()
                    ),
                    pruned_anchors: pruned,
                    tokens_before: before,
                    tokens_after: after,
                })
            }
            wf_execution_shared::CompactionOutcome::View(plan) => {
                drive_manual_view_signal(ctx, &entity, plan, engine).await
            }
        },
        Err(e) => Ok(CompactResult {
            applied: false,
            kind: "error".to_string(),
            engine: Some(engine),
            detail: e.to_string(),
            pruned_anchors: Vec::new(),
            tokens_before: None,
            tokens_after: None,
        }),
    }
}

/// Drive a manual `View` outcome through the forced summary-signal path and
/// settle until the version advances. Shares the backpressure and settle
/// semantics with automatic compaction; only the trigger is manual.
async fn drive_manual_view_signal(
    ctx: &ApiContext,
    entity: &std::sync::Arc<wf_agent::entity::AgentLoopEntity>,
    plan: wf_execution_shared::ViewPlan,
    engine: String,
) -> ApiResult<CompactResult> {
    use wf_execution_shared::context_store::CompressionSettleOutcome;
    let (version, hot, context_limit, snapshot, token_estimation) = {
        let conversation = entity.conversation().read().await;
        (
            conversation.conversation_version(),
            conversation.view_token_estimate(),
            conversation.context_limit(),
            conversation.view_messages(),
            conversation.compaction_state().token_estimation.clone(),
        )
    };
    let items = plan.items;
    let drops = plan.drops;
    let directive = plan.directive.unwrap_or_default();
    let freed = plan.freed_tokens;
    {
        let mut conversation = entity.conversation().write().await;
        conversation.set_pending_compaction(items.clone(), drops.clone());
    }
    let emission = wf_execution_shared::CompressionSignalRequest {
        target: wf_execution_shared::CONVERSATION_CONTEXT_ID,
        tokens_used: hot,
        token_limit: context_limit,
        array_version: version,
        forced: true,
        messages: &snapshot,
        plan: &items,
        directive: &directive,
        token_estimation: token_estimation.as_ref(),
        execution_id: entity.id(),
        agent_loop_id: Some(entity.id()),
        static_defs: &[],
    };
    let (signal_outcome, audit) = wf_execution_shared::deliver_compression_signal(
        ctx.hook_handler_registry.as_deref(),
        Some(&ctx.event_bus),
        &emission,
        entity.get_abort_signal(),
    )
    .await;
    let _ = ctx.event_bus.publish(audit);
    let anchored = {
        entity
            .conversation()
            .write()
            .await
            .apply_emission_disposition(&signal_outcome, version, true)
    };
    if !anchored {
        return Ok(CompactResult {
            applied: false,
            kind: "view".to_string(),
            engine: Some(engine),
            detail: format!(
                "manual view signal not taken ({signal_outcome:?}); no flight anchored"
            ),
            pruned_anchors: Vec::new(),
            tokens_before: Some(hot),
            tokens_after: None,
        });
    }
    let execution_id = entity.id().to_string();
    let conversation_handle = entity.conversation().clone();
    let bus_handle = ctx.event_bus.clone();
    let abort = entity.get_abort_signal();
    let settle = wf_execution_shared::context_store::settle_compression_anchor(
        version,
        30_000,
        Some(abort),
        {
            let handle = conversation_handle.clone();
            move || {
                let handle = handle.clone();
                async move { handle.read().await.conversation_version() }
            }
        },
        {
            let handle = conversation_handle.clone();
            move || {
                let handle = handle.clone();
                async move {
                    !handle
                        .read()
                        .await
                        .compression_flight()
                        .is_some_and(|flight| {
                            wf_execution_shared::check_anchor(flight.version, version)
                        })
                }
            }
        },
        {
            let bus = bus_handle.clone();
            let execution_id = execution_id.clone();
            move || {
                let bus = bus.clone();
                let execution_id = execution_id.clone();
                async move {
                    wf_execution_shared::context_store::find_compression_failure(
                        &bus.recent_events(),
                        &execution_id,
                        version,
                        None,
                    )
                }
            }
        },
    )
    .await;
    match settle {
        CompressionSettleOutcome::VersionAdvanced => {
            let after = entity.conversation().read().await.view_token_estimate();
            Ok(CompactResult {
                applied: true,
                kind: "view".to_string(),
                engine: Some(engine),
                detail: format!(
                    "manual view settled; projected {hot} -> {after} tokens (planned freed {freed})"
                ),
                pruned_anchors: Vec::new(),
                tokens_before: Some(hot),
                tokens_after: Some(after),
            })
        }
        other => {
            let message = wf_execution_shared::settle_parking_message(
                wf_execution_shared::CONVERSATION_CONTEXT_ID,
                version,
                &other,
            )
            .unwrap_or_else(|| format!("manual view settle ended as {other:?}"));
            Ok(CompactResult {
                applied: false,
                kind: "view".to_string(),
                engine: Some(engine),
                detail: message,
                pruned_anchors: Vec::new(),
                tokens_before: Some(hot),
                tokens_after: None,
            })
        }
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
        // Manual anchors share backpressure with automatic compaction: a
        // still anchored flight is about to land, and this append would bump
        // the version and orphan it. Reject as busy so the caller retries
        // after settle; an expired flight is cleared first like manual
        // compression does.
        if let Some(flight) = session.compression_flight() {
            let version = session.conversation_version();
            if wf_execution_shared::check_anchor(flight.version, version) {
                return Err(ApiError::Validation(format!(
                    "compression flight already anchored at version {version}; retry after settle"
                )));
            }
            session.clear_pending_compaction();
            session.end_compression_flight(flight.version);
        }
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
    let removed = entity.conversation().write().await.remove_anchor(anchor_id);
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

    #[tokio::test]
    async fn anchored_flight_rejects_manual_anchor_until_stale() {
        let (ctx, entity) = live_loop().await;
        let version = entity.conversation().read().await.conversation_version();
        entity
            .conversation()
            .write()
            .await
            .begin_compression_flight(version, false);
        assert!(
            anchor_loop_range(&ctx, "loop-anchors", 0, 1, "x".to_string(), "t".to_string())
                .await
                .is_err()
        );
        // A newer append invalidates the flight anchor, so the manual anchor
        // clears the expired flight and lands.
        entity
            .conversation()
            .write()
            .await
            .add_message(message("m4", "four"));
        anchor_loop_range(
            &ctx,
            "loop-anchors",
            0,
            1,
            "head".to_string(),
            "t".to_string(),
        )
        .await
        .expect("anchor accepted after stale flight");
        assert!(entity
            .conversation()
            .read()
            .await
            .compression_flight()
            .is_none());
    }
}
