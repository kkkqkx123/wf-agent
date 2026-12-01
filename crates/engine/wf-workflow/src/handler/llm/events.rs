use std::collections::HashMap;

use serde_json::Value;
use wf_core::EventBus;
use wf_execution_shared::context::NodeExecutionContext;
use wf_types::events::{BaseEvent, EventType};
use wf_types::llm::LlmRequest;

use super::messages::declared_contexts;
use crate::message_context;

pub fn emit_llm_event(
    event_bus: Option<&EventBus>,
    event_type: EventType,
    ctx: &NodeExecutionContext,
    metadata: HashMap<String, Value>,
) {
    let Some(bus) = event_bus else {
        tracing::debug!(
            execution_id = %ctx.execution_id,
            node_id = %ctx.node_id,
            ?event_type,
            "no event bus, skipping llm event"
        );
        return;
    };
    bus.publish_logged(
        BaseEvent {
            id: wf_types::Id::new(),
            r#type: event_type,
            timestamp: wf_common::now(),
            workflow_id: Some(ctx.execution_id.clone()),
            execution_id: Some(ctx.execution_id.clone()),
            // A plain workflow LLM node is not an agent loop; the id stays None
            // so listeners can tell agent-owned targets (agent_loop_id present)
            // from workflow variable-map targets.
            agent_loop_id: None,

            event_name: None,
            metadata: Some(metadata),
        },
        &format!("workflow={} llm={}", ctx.execution_id, ctx.node_id),
    )
    .ok();
}

/// Publish the stream termination event (error vs abort) for the LLM node's
/// streaming path. Consumer-layer publishing keeps wf-llm free of the event
/// bus dependency; the builders live in wf-llm.
pub fn publish_stream_termination(
    event_bus: Option<&EventBus>,
    ctx: &NodeExecutionContext,
    profile_id: &str,
    aborted: bool,
    message: &str,
) {
    let Some(bus) = event_bus else {
        tracing::debug!(
            execution_id = %ctx.execution_id,
            node_id = %ctx.node_id,
            "no event bus, skipping llm stream termination event"
        );
        return;
    };
    if aborted {
        bus.publish_logged(
            wf_execution_shared::build_llm_stream_aborted_event(
                &ctx.execution_id,
                None,
                message,
                profile_id,
            ),
            &format!(
                "workflow={} llm={} stream-aborted",
                ctx.execution_id, ctx.node_id
            ),
        )
        .ok();
    } else {
        bus.publish_logged(
            wf_execution_shared::build_llm_stream_error_event(
                &ctx.execution_id,
                None,
                message,
                profile_id,
            ),
            &format!(
                "workflow={} llm={} stream-error",
                ctx.execution_id, ctx.node_id
            ),
        )
        .ok();
    }
}

/// Safety-net path: the provider rejected the *actual* request with a
/// context-length-exceeded error. Emit a forced CONTEXT_COMPRESSION_REQUESTED
/// (audit copy) and dispatch the compression signal over the real request
/// messages so the chain fires even though the (undercounting) estimate
/// never crossed the threshold.
pub async fn publish_forced_compression(ctx: &NodeExecutionContext, request: &LlmRequest) {
    let Some(ref bus) = ctx.event_bus else {
        return;
    };
    // Nested compression runs never re-emit (chicken-and-egg guard).
    if message_context::compression_depth(&ctx.variables) > 0 {
        return;
    }
    let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
    let target = declared_contexts(config)
        .first()
        .cloned()
        .unwrap_or_else(|| message_context::DEFAULT_CONTEXT_ID.to_string());
    let tokens_used = u64::from(wf_llm::estimate_request_tokens(request));
    let message_count = request.messages.len();
    let array_version = message_context::array_version(&ctx.variables, &target);
    // Dedup: a regular compression signal for this version already fired.
    if !message_context::should_emit_compression(&ctx.variables, &target, array_version) {
        return;
    }
    let context_limit = if let Some(ref tracker) = ctx.token_tracker {
        tracker.lock().await.context_limit()
    } else {
        0
    };
    // With no model window the budget is unknown: report a zero limit with
    // the unknown-budget marker instead of a fabricated ratio.
    let effective_limit = if context_limit > 0 {
        context_limit
    } else {
        tracing::warn!(
            execution_id = %ctx.execution_id,
            node_id = %ctx.node_id,
            "forced compression with unknown context budget"
        );
        0
    };
    let limits =
        wf_execution_shared::resolve_effective_compaction_limits(ctx.compaction_limits.clone());
    let engine: std::sync::Arc<dyn wf_execution_shared::CompactionEngine> =
        if let Some(ref engine) = ctx.compaction_engine {
            engine.clone()
        } else {
            std::sync::Arc::new(
                wf_execution_shared::compaction::builtin::BuiltinEngine,
            )
        };
    let forced_plan = {
        let cancel = ctx.cancellation.clone().unwrap_or_default();
        let window = crate::message_context::window_for_limit(effective_limit);
        let state = crate::message_context::compaction_state(&ctx.variables, &target);
        let (history, seqs) = if window == 0 {
            (request.messages.clone(), (0..request.messages.len() as u64).collect())
        } else {
            let (full_history, full_seqs) =
                crate::message_context::history_with_seqs(&ctx.variables, &target);
            if full_history.is_empty() {
                (request.messages.clone(), (0..request.messages.len() as u64).collect())
            } else {
                (full_history, full_seqs)
            }
        };
        let view = wf_types::message::MessageView::Full;
        let call = wf_execution_shared::CompactionCall {
            execution_id: &ctx.execution_id,
            messages: &request.messages,
            history: &history,
            seqs: &seqs,
            view: &view,
            state: &state,
            limits: &limits,
            hot_tokens: tokens_used,
            window_tokens: window,
            context_limit: effective_limit,
            version: array_version,
            cancel: &cancel,
        };
        let sink =
            wf_execution_shared::TracingProgressSink::new(engine.name(), &ctx.execution_id);
        let range = wf_types::message::SeqRange {
            start: 0,
            end: request.messages.len().saturating_sub(1) as u64,
        };
        match engine.compact_region(&call, &sink, range).await {
            Ok(wf_execution_shared::CompactionOutcome::View(plan)) => {
                let directive = match wf_execution_shared::compaction::sanitize_directive(
                    plan.directive.as_deref(),
                ) {
                    Ok(value) => value.unwrap_or_default(),
                    Err(_) => String::new(),
                };
                crate::message_context::set_pending_compaction(
                    &ctx.variables,
                    &target,
                    plan.items.clone(),
                    plan.drops.clone(),
                );
                (plan.items, directive)
            }
            Ok(wf_execution_shared::CompactionOutcome::Replace(replacement)) => {
                let call_for_proof = wf_execution_shared::CompactionCall {
                    execution_id: &ctx.execution_id,
                    messages: &request.messages,
                    history: &history,
                    seqs: &seqs,
                    view: &view,
                    state: &state,
                    limits: &limits,
                    hot_tokens: tokens_used,
                    window_tokens: window,
                    context_limit: effective_limit,
                    version: array_version,
                    cancel: &cancel,
                };
                if wf_execution_shared::validate_replacement(
                    engine.name(),
                    engine.capabilities(),
                    &call_for_proof,
                    replacement.as_ref(),
                    wf_execution_shared::R_MIN_RANGE_DEFAULT,
                )
                .is_ok()
                {
                    let active = crate::message_context::get_context(&ctx.variables, &target);
                    let active_seqs =
                        crate::message_context::active_seqs(&ctx.variables, &target);
                    let mut kept = Vec::new();
                    for (message, seq) in active.iter().zip(active_seqs.iter()) {
                        if *seq < replacement.start_seq || *seq > replacement.end_seq {
                            kept.push(message.clone());
                        }
                    }
                    let mut next = Vec::with_capacity(kept.len().saturating_add(1));
                    next.push(replacement.summary.clone());
                    next.extend(kept);
                    crate::message_context::register_context(&ctx.variables, &target, next);
                }
                (Vec::new(), String::new())
            }
            _ => {
                let fallback = wf_execution_shared::forced_stateless_plan(
                    &request.messages,
                    tokens_used,
                    effective_limit,
                    &limits,
                    array_version,
                );
                crate::message_context::set_pending_compaction(
                    &ctx.variables,
                    &target,
                    fallback.clone(),
                    Vec::new(),
                );
                (fallback, String::new())
            }
        }
    };
    let (stateless_plan, forced_directive) = forced_plan;
    let _ = message_count;
    let emission = wf_execution_shared::UnifiedEmission {
        target: &target,
        tokens_used,
        token_limit: effective_limit,
        array_version,
        forced: true,
        messages: &request.messages,
        plan: &stateless_plan,
        directive: &forced_directive,
        execution_id: &ctx.execution_id,
        agent_loop_id: None,
        static_defs: &ctx.hook_definitions,
    };
    let (outcome, audit) = wf_execution_shared::dispatch_unified_emission(
        ctx.hook_handler_registry.as_deref(),
        ctx.event_bus.as_deref(),
        &emission,
        ctx.cancellation.clone().unwrap_or_default(),
    )
    .await;
    bus.publish_logged(
        audit,
        &format!(
            "workflow={} llm={} forced-compression",
            ctx.execution_id, ctx.node_id
        ),
    )
    .ok();
    let disposition = wf_execution_shared::disposition_for_outcome(&outcome);
    match &disposition {
        wf_execution_shared::CompactionOutcomeDisposition::AnchorFlight => {}
        wf_execution_shared::CompactionOutcomeDisposition::ClearWithoutStreak => {
            if let wf_execution_shared::CompressionSignalOutcome::Vetoed { reason } = &outcome {
                tracing::warn!(
                    execution_id = %ctx.execution_id,
                    node_id = %ctx.node_id,
                    target = %target,
                    reason = %reason,
                    "forced compression signal vetoed; audit event kept with cancelled marker, flight not anchored"
                );
            }
            crate::message_context::clear_pending_compaction(&ctx.variables, &target);
        }
        wf_execution_shared::CompactionOutcomeDisposition::ClearWithStreak => {
            crate::message_context::clear_pending_compaction(&ctx.variables, &target);
            tracing::warn!(
                execution_id = %ctx.execution_id,
                node_id = %ctx.node_id,
                target = %target,
                "forced compression signal has no taker; audit event kept with no_taker marker, flight not anchored"
            );
        }
    }
    message_context::mark_compression_emitted(&ctx.variables, &target, array_version);
    if let Some(ref tracker) = ctx.token_tracker {
        let mut tracker = tracker.lock().await;
        // Shared disposition: only the anchored case starts a flight.
        if matches!(
            disposition,
            wf_execution_shared::CompactionOutcomeDisposition::AnchorFlight
        ) {
            tracker.reset_no_taker(&target);
            tracker.begin_compression_flight(&target, array_version, true);
        } else if matches!(
            disposition,
            wf_execution_shared::CompactionOutcomeDisposition::ClearWithStreak
        ) {
            let streak = tracker.record_no_taker(&target);
            wf_execution_shared::report_forced_no_taker(&target, streak);
        }
        super::token_budget::persist_tracker_state(ctx, &tracker);
    }
}

/// Dispatch the `CONTEXT_COMPRESSION_REQUESTED` engine signal through the
/// shared context store: observers fire first, then — unless vetoed — the
/// named takeover runs (or a supplied replacement is published).
/// Workflow targets have no `agent_loop_id`: the write-back goes through
/// the execution registry. Callers anchor backpressure only on
/// [`wf_execution_shared::CompressionSignalOutcome::Taken`].
/// Dispatch the `CONTEXT_COMPRESSION_REQUESTED` engine signal with the
/// node execution's static definitions threaded through, so node-declared
/// definitions can veto at the signal point.
pub async fn dispatch_compression_signal(
    ctx: &NodeExecutionContext,
    request: &wf_execution_shared::ContextCompressionRequest<'_>,
) -> wf_execution_shared::CompressionSignalOutcome {
    wf_execution_shared::context_store::dispatch_compression_signal(
        ctx.hook_handler_registry.as_deref(),
        ctx.event_bus.as_deref(),
        &ctx.execution_id,
        None,
        ctx.cancellation.clone().unwrap_or_default(),
        request,
        &ctx.hook_definitions,
    )
    .await
}
