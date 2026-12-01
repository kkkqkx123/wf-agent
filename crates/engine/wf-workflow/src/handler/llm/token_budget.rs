use serde_json::Value;
use wf_execution_shared::context::NodeExecutionContext;
use wf_llm::LlmGateway;

use super::messages::{declared_contexts, injected_messages, read_context_id};
use crate::message_context;

/// Variable-map key carrying the execution-scoped token tracker state so
/// checkpoints restore the guards and accumulations with the execution state.
pub const TRACKER_STATE_KEY: &str = "__token_tracker__";

/// Metadata key of the preflight warning carrying per-array budget details.
pub const KEY_ARRAY_DETAILS: &str = "array_details";

/// Restore the execution-scoped tracker from the variable map once (checkpoint
/// symmetry): a fresh execution tracker (no accumulated state) picks up
/// the checkpointed guards and accumulations together with the variables.
pub fn restore_tracker_from_variables(
    ctx: &NodeExecutionContext,
    tracker: &mut wf_execution_shared::TokenUsageTracker,
) {
    if tracker.cumulative_usage().total_tokens > 0 || tracker.estimated_total() > 0 {
        return;
    }
    let Some(value) = ctx.variables.get(TRACKER_STATE_KEY) else {
        return;
    };
    match serde_json::from_value(value.clone()) {
        Ok(state) => tracker.restore(state),
        Err(e) => {
            tracing::warn!(
                key = TRACKER_STATE_KEY,
                error = %e,
                "token tracker state is corrupted, starting without checkpointed guards"
            );
        }
    }
}

/// Persist the execution-scoped tracker state into the variable map so
/// checkpoints (which snapshot the variables) restore the guards too.
pub fn persist_tracker_state(
    ctx: &NodeExecutionContext,
    tracker: &wf_execution_shared::TokenUsageTracker,
) {
    if let Ok(value) = serde_json::to_value(tracker.state()) {
        ctx.variables.insert(TRACKER_STATE_KEY.to_string(), value);
    }
}

/// Emit token usage events (actual-first task budget, calibrated compression):
///
/// - warning: task budget (billed cumulative vs task limit),
///   single-shot guard;
/// - limit exceeded: task budget, one emission per 50% tier band
///   (100%, 150%, 200%, ...);
/// - compression requested: per declared named array, driven by the
///   incremental ledger estimate plus this request's dynamic overhead
///   (system prompt, transform injections, inline messages, tool-loop
///   turns, tool declarations — everything assembled into the request
///   beyond the read array, computed fresh and never accumulated into
///   the ledger), calibrated by the actual-minus-estimated bias, compared
///   against the model-window context budget, guarded by the array
///   version (single-shot per version, checkpointed in the ledger).
///
/// Nested compression runs (see [`crate::message_context::compression_depth`])
/// never emit: the summary sub-workflow summarizes an already over-budget
/// snapshot and must not recurse into its own compression chain.
pub async fn emit_token_usage_events(
    ctx: &NodeExecutionContext,
    warning_threshold: u64,
    request: &wf_types::llm::LlmRequest,
) {
    let (Some(ref tracker), Some(ref bus)) = (&ctx.token_tracker, &ctx.event_bus) else {
        return;
    };
    let mut tracker = tracker.lock().await;
    let token_limit = tracker.token_limit();
    let context_limit = tracker.context_limit();
    if token_limit == 0 && context_limit == 0 {
        return;
    }
    let tokens_used = tracker.billed_total();
    if token_limit > 0 && tracker.consume_warning(warning_threshold as f64) {
        let percentage = tracker.billed_usage_percentage().unwrap_or(0.0);
        bus.publish_logged(
            wf_execution_shared::build_token_usage_warning_event(
                &ctx.execution_id,
                Some(&ctx.node_id),
                tokens_used,
                token_limit,
                percentage,
            ),
            &format!(
                "workflow={} llm={} token-warning",
                ctx.execution_id, ctx.node_id
            ),
        )
        .ok();
    }
    if token_limit > 0 && tracker.consume_limit_exceeded_tier().is_some() {
        bus.publish_logged(
            wf_execution_shared::build_token_limit_exceeded_event(
                &ctx.execution_id,
                Some(&ctx.node_id),
                tokens_used,
                token_limit,
            ),
            &format!(
                "workflow={} llm={} token-exceeded",
                ctx.execution_id, ctx.node_id
            ),
        )
        .ok();
    }
    if context_limit == 0 {
        return;
    }
    if crate::message_context::compression_depth(&ctx.variables) > 0 {
        return;
    }

    let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
    let injected_count = injected_messages(config).len();
    // Stable projection is the read projection estimate; the ledger keeps
    // only the version and the guard, never a second estimate. The shared
    // dynamic overhead beyond the read array applies to every declared
    // target, and the bias synthesis stays on the shared helper so agent
    // and workflow emitters agree on the full hot formula.
    let request_estimate = u64::from(wf_llm::estimate_request_tokens(request));
    let read_stable = wf_execution_shared::stable_projection(&message_context::get_context(
        &ctx.variables,
        read_context_id(config),
    ));
    let shared_dynamic =
        wf_execution_shared::context_store::dynamic_request_overhead(request_estimate, read_stable);
    let bias = tracker.calibration_bias();
    for context_id in declared_contexts(config) {
        let context_messages = message_context::get_context(&ctx.variables, &context_id);
        if context_messages.is_empty() {
            // No named array to compress: nothing to write back to.
            continue;
        }
        let stable = wf_execution_shared::stable_projection(&context_messages);
        let estimated =
            wf_execution_shared::hot_estimate_with_shared_dynamic(stable, shared_dynamic, bias);
        let version = message_context::array_version(&ctx.variables, &context_id);
        // Workflow targets keep no block table, so the layered decision
        // ladder cannot run here. The emission line still derives from the
        // same compact-over-hard factor as the agent ladder, so moderately
        // over-budget arrays emit a single summary while far over-budget
        // ones escalate to the chunked stateless plan below.
        let limits =
            wf_execution_shared::resolve_effective_compaction_limits(ctx.compaction_limits.clone());
        if wf_execution_shared::should_emit_workflow_hot(estimated, context_limit, &limits, false)
            && message_context::should_emit_compression(&ctx.variables, &context_id, version)
        {
            // The stateless plan honors the configured strategy: the
            // single-summary strategy keeps one summary, the built-in
            // strategy may chunk far over-budget snapshots. It never
            // consults planning advice, so no directive applies.
            let stateless_plan = wf_execution_shared::forced_stateless_plan(
                &context_messages,
                estimated,
                context_limit,
                &limits,
                version,
            );
            // Single shared emission entry: request build, sync dispatch and
            // audit annotation live in the shared layer.
            let emission = wf_execution_shared::UnifiedEmission {
                target: &context_id,
                tokens_used: estimated,
                token_limit: context_limit,
                array_version: version,
                forced: false,
                messages: &context_messages,
                plan: &stateless_plan,
                // Known boundary: the stateless plan never consults planning
                // advice, so no request-level directive can reach this path.
                // Any future directive must pass the shared
                // `sanitize_directive` length and token dual constraint
                // before entering the signal.
                directive: "",
                execution_id: &ctx.execution_id,
                agent_loop_id: None,
                static_defs: &ctx.hook_definitions,
            };
            let (outcome, mut event) = wf_execution_shared::dispatch_unified_emission(
                ctx.hook_handler_registry.as_deref(),
                ctx.event_bus.as_deref(),
                &emission,
                ctx.cancellation.clone().unwrap_or_default(),
            )
            .await;
            if injected_count > 0 {
                if let Some(meta) = event.metadata.as_mut() {
                    meta.insert(
                        wf_execution_shared::KEY_INJECTED_MESSAGE_COUNT.to_string(),
                        Value::Number(serde_json::Number::from(injected_count as u64)),
                    );
                }
            }
            bus.publish_logged(
                event,
                &format!(
                    "workflow={} llm={} compression-requested",
                    ctx.execution_id, ctx.node_id
                ),
            )
            .ok();
            match &outcome {
                wf_execution_shared::CompressionSignalOutcome::Taken => {
                    tracker.reset_no_taker(&context_id);
                }
                wf_execution_shared::CompressionSignalOutcome::Vetoed { reason } => {
                    tracing::warn!(
                        execution_id = %ctx.execution_id,
                        node_id = %ctx.node_id,
                        target = %context_id,
                        reason = %reason,
                        "compression signal vetoed; flight not anchored"
                    );
                }
                wf_execution_shared::CompressionSignalOutcome::Untaken => {
                    let streak = tracker.record_no_taker(&context_id);
                    wf_execution_shared::report_no_taker(&context_id, version, streak);
                }
            }
            message_context::mark_compression_emitted(&ctx.variables, &context_id, version);
            // Backpressure anchor: the next node waits for this version to
            // settle before re-sending the over-budget array. Anchored only
            // on `Taken` (shared predicate).
            if wf_execution_shared::emission_should_anchor(&outcome) {
                tracker.begin_compression_flight(&context_id, version, false);
            }
            // Shared emission vocabulary with the agent waiter: `legacy`
            // marks the single-summary shape, `plan` the chunked stateless
            // shape. Workflow emissions are never aggressive.
            if let Some(ref metrics) = ctx.metrics {
                metrics.compaction().record_plan_emitted(
                    if stateless_plan.is_empty() {
                        "legacy"
                    } else {
                        "plan"
                    },
                    false,
                );
            }
            persist_tracker_state(ctx, &tracker);
        }
    }
}

/// Blocking backpressure gate for workflow LLM nodes: when any declared
/// array carries an in-flight compression anchored at its current version,
/// wait for the write-back to land before assembling the request. A
/// compression failure or a settle timeout pauses the owning execution
/// into an externally perceivable state and ends the node; cancellation
/// aborts the wait.
pub async fn await_compression_settle(
    ctx: &NodeExecutionContext,
) -> crate::error::WorkflowResult<()> {
    let Some(ref tracker) = ctx.token_tracker else {
        return Ok(());
    };
    let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
    let targets = declared_contexts(config);
    if targets.is_empty() {
        return Ok(());
    }
    let anchored: Vec<(String, u64)> = {
        let tracker = tracker.lock().await;
        targets
            .into_iter()
            .filter_map(|id| {
                let version = message_context::array_version(&ctx.variables, &id);
                // Shared anchor predicate with the agent waiter: the result
                // only applies while the array is still at its emission
                // version.
                let in_flight = tracker.compression_flight(&id).is_some_and(|flight| {
                    wf_execution_shared::check_anchor(flight.version, version)
                });
                in_flight.then_some((id, version))
            })
            .collect()
    };
    if anchored.is_empty() {
        return Ok(());
    }
    let execution_id = ctx.execution_id.to_string();
    let timeout_ms = wf_execution_shared::effective_settle_timeout_ms(None);
    for (target, version) in anchored {
        let outcome = wf_execution_shared::context_store::settle_compression_anchor(
            version,
            timeout_ms,
            ctx.cancellation.clone(),
            {
                let variables = ctx.variables.clone();
                let target = target.clone();
                move || {
                    let variables = variables.clone();
                    let target = target.clone();
                    async move { message_context::array_version(&variables, &target) }
                }
            },
            {
                let tracker = tracker.clone();
                let target = target.clone();
                move || {
                    let tracker = tracker.clone();
                    let target = target.clone();
                    async move {
                        tracker
                            .lock()
                            .await
                            .compression_flight(&target)
                            .is_none_or(|flight| {
                                !wf_execution_shared::check_anchor(flight.version, version)
                            })
                    }
                }
            },
            {
                let bus = ctx.event_bus.clone();
                let execution_id = execution_id.clone();
                let target = target.clone();
                move || {
                    let bus = bus.clone();
                    let execution_id = execution_id.clone();
                    let target = target.clone();
                    async move {
                        bus.as_ref().and_then(|bus| {
                            wf_execution_shared::context_store::find_compression_failure(
                                &bus.recent_events(),
                                &execution_id,
                                version,
                                Some(target.as_str()),
                            )
                        })
                    }
                }
            },
        )
        .await;
        // Single parking rule shared with the agent waiter: version advance
        // continues, cancellation aborts, every other terminal parks with
        // the same message shape (workflow keeps its classified-failure
        // product form, the agent keeps its pause form).
        if let Some(message) =
            wf_execution_shared::settle_parking_message(&target, version, &outcome)
        {
            pause_for_compression_failure(ctx, &message);
            return Err(compression_failure(ctx, message));
        }
        match outcome {
            wf_execution_shared::context_store::CompressionSettleOutcome::VersionAdvanced => {}
            wf_execution_shared::context_store::CompressionSettleOutcome::Cancelled => {
                return Err(crate::error::WorkflowError::NodeFailure {
                    node_id: ctx.node_id.clone(),
                    category:
                        wf_types::workflow::error_branch::NodeErrorCategory::CancelledInterrupted,
                    detail: "aborted while waiting for compression".to_string(),
                    failure_source: wf_types::workflow::error_branch::NodeFailureSource::Handler,
                });
            }
            _ => {}
        }
    }
    Ok(())
}

/// Pause the owning execution after a terminal compression failure so the
/// coordinator ends the run through the standard paused protocol (an
/// externally perceivable state awaiting resume/stop) instead of reporting
/// a plain node failure. The node still ends with an error; the pause
/// signal decides how the coordinator records the outcome.
fn pause_for_compression_failure(ctx: &NodeExecutionContext, message: &str) {
    tracing::warn!(
        execution_id = %ctx.execution_id,
        node_id = %ctx.node_id,
        "{message}; pausing the execution for external handling"
    );
    if let Some(ref interruption) = ctx.interruption {
        let _ = interruption.pause();
    }
}

/// Terminal compression failure carrying its routing category so the
/// coordinator's error-branch table sees it by type, not by message text.
fn compression_failure(ctx: &NodeExecutionContext, detail: String) -> crate::error::WorkflowError {
    crate::error::WorkflowError::NodeFailure {
        node_id: ctx.node_id.clone(),
        category: wf_types::workflow::error_branch::NodeErrorCategory::CompressionFailure,
        detail,
        failure_source: wf_types::workflow::error_branch::NodeFailureSource::Handler,
    }
}

/// Still-over-budget escalation gate: when consecutive compressed results
/// for a declared array all exceed the budget, the content is uncompressible
/// at this budget and further summary runs only burn model calls. Pause the
/// owning execution for external handling instead of compressing forever.
/// The streak resets here so a resume gets a fresh strike budget rather
/// than re-parking immediately. Call after [`await_compression_settle`] on
/// every tool-loop round; returns the routing failure when parked.
///
/// Formal outlet for variable-map arrays: parking, not a handoff document.
/// Handoff documents with an archive index stay agent-session-only; workflow
/// arrays share the agent escalation wording and streak threshold through
/// the shared parking message.
pub async fn check_still_over_budget_escalation(
    ctx: &NodeExecutionContext,
) -> crate::error::WorkflowResult<()> {
    let Some(ref tracker) = ctx.token_tracker else {
        return Ok(());
    };
    let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
    let mut escalated: Option<(String, u32)> = None;
    {
        let mut tracker = tracker.lock().await;
        for context_id in declared_contexts(config) {
            if tracker.should_escalate_still_over_budget(&context_id) {
                let streak = tracker.still_over_budget_count(&context_id);
                tracker.reset_still_over_budget(&context_id);
                escalated = Some((context_id, streak));
                break;
            }
        }
        if escalated.is_some() {
            persist_tracker_state(ctx, &tracker);
        }
    }
    if let Some((target, streak)) = escalated {
        // Shared escalation wording with the agent waiter.
        let message = wf_execution_shared::still_over_budget_park_message(&target, streak);
        pause_for_compression_failure(ctx, &message);
        return Err(compression_failure(ctx, message));
    }
    Ok(())
}

/// Initialize the execution-scoped tracker limits from the node config
/// (task budget) and the model window (context budget), then restore
/// checkpointed guards. Single lock acquisition covers setup and restore.
pub async fn setup_token_tracker(
    ctx: &NodeExecutionContext,
    exec_config: &wf_types::llm::LlmExecutionConfig,
    enabled: bool,
    context_budget: u64,
) {
    if !enabled {
        return;
    }
    if let Some(ref tracker) = ctx.token_tracker {
        let mut tracker = tracker.lock().await;
        if let Some(token_limit) = exec_config.token_limit.map(u64::from) {
            if tracker.token_limit() == 0 && token_limit > 0 {
                tracker.set_token_limit(token_limit);
            }
        }
        if tracker.context_limit() == 0 && context_budget > 0 {
            tracker.set_context_limit(context_budget);
        }
        restore_tracker_from_variables(ctx, &mut tracker);
    }
}

/// Pre-request context budget check: the whole-request estimate (and, near
/// the threshold, the provider count-tokens API as a higher-precision
/// estimate) is compared against the model-window context budget.
/// Estimation is approximate, so this is a warning only (never blocks the
/// request); the warning carries per-array budget details so listeners can
/// route per-array strategies.
pub async fn check_preflight_budget(
    ctx: &NodeExecutionContext,
    gateway: &LlmGateway,
    request: &wf_types::llm::LlmRequest,
    enabled: bool,
) {
    if !enabled {
        return;
    }
    // Nested compression runs stay silent (chicken-and-egg guard).
    if message_context::compression_depth(&ctx.variables) > 0 {
        return;
    }
    let Some(ref tracker) = ctx.token_tracker else {
        return;
    };
    let context_limit = {
        let tracker = tracker.lock().await;
        tracker.context_limit()
    };
    if context_limit == 0 {
        return;
    }
    let estimated = wf_execution_shared::context_store::refine_request_estimate(
        gateway,
        request,
        context_limit,
        ctx.cancellation.clone(),
    )
    .await;
    let mut tracker = tracker.lock().await;
    if estimated > context_limit && tracker.consume_preflight_warning() {
        if let Some(ref bus) = ctx.event_bus {
            let mut event = wf_execution_shared::context_store::build_preflight_warning_event(
                &ctx.execution_id,
                Some(&ctx.node_id),
                estimated,
                context_limit,
            );
            let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
            let array_details: Vec<Value> = declared_contexts(config)
                .iter()
                .map(|id| {
                    let msgs = message_context::get_context(&ctx.variables, id);
                    serde_json::json!({
                        "context_id": id,
                        "tokens": wf_execution_shared::stable_projection(&msgs),
                        "message_count": msgs.len(),
                    })
                })
                .collect();
            if let Some(meta) = event.metadata.as_mut() {
                meta.insert(KEY_ARRAY_DETAILS.to_string(), Value::Array(array_details));
            }
            bus.publish_logged(
                event,
                &format!(
                    "workflow={} llm={} compression-requested",
                    ctx.execution_id, ctx.node_id
                ),
            )
            .ok();
        }
    }
}

/// Record the non-streaming request outcome on the decision track (local
/// estimate always) and the cost track (provider usage or estimated marker),
/// then persist the tracker state for checkpoint symmetry.
pub async fn record_non_stream_usage(
    ctx: &NodeExecutionContext,
    request: &wf_types::llm::LlmRequest,
    response: &wf_types::llm::LlmResult,
    enabled: bool,
) {
    if !enabled {
        return;
    }
    if let Some(ref tracker) = ctx.token_tracker {
        let mut tracker = tracker.lock().await;
        let completion = response.content.as_deref().unwrap_or_default();
        let prompt_est = wf_llm::estimate_request_tokens(request);
        let completion_est = wf_llm::estimate_tokens(completion) as u32;
        if let Some(usage) = &response.usage {
            tracker.update_api_usage(usage);
            tracker.accumulate_estimated_usage(prompt_est, completion_est);
        } else {
            tracker.update_estimated_usage(prompt_est, completion_est);
        }
        tracker.finalize_current_request();
        persist_tracker_state(ctx, &tracker);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use wf_core::EventBus;
    use wf_types::events::EventType;
    use wf_types::message::{Message, MessageRole};
    use wf_types::node::StaticNodeType;

    use super::super::messages::text_message;
    use super::*;

    fn bare_request(messages: Vec<Message>) -> wf_types::llm::LlmRequest {
        wf_types::llm::LlmRequest {
            profile_id: "mock".to_string(),
            messages,
            parameters: None,
            generation: None,
            tools: None,
            tool_call_protocol: None,
            locked_tool_call_protocol: None,
            violation_policy: None,
            execution_id: None,
            stream: None,
            dead_loop_detection: None,
            protocol_auto_converted: None,
            timeout_ms: None,
            prompt_caching: None,
            cached_content: None,
            max_retries: None,
            retry_delay_ms: None,
            extra_headers: None,
        }
    }

    /// The system prompt and inline messages assembled into the request are
    /// part of the context budget even though they never enter the array
    /// ledger: a bare array under the limit must still trigger compression
    /// once the request-level overhead crosses the threshold.
    #[tokio::test]
    async fn emission_counts_system_prompt_and_inline_messages() {
        // The engine under test reads the bootstrap-owned compaction
        // global; unit tests run without a bootstrap, so install the
        // built-in limits first.
        wf_execution_shared::set_process_compaction_limits(
            wf_execution_shared::builtin_compaction_limits(),
        );
        let bus = Arc::new(EventBus::new(16));
        let mut sub = bus.subscribe();
        let vars = Arc::new(dashmap::DashMap::new());

        let history = vec![
            text_message(
                MessageRole::User,
                "what did we decide earlier about the storage layout".to_string(),
            ),
            text_message(
                MessageRole::Assistant,
                "we settled on a single append-only ledger per named array".to_string(),
            ),
        ];
        message_context::append_context(&vars, "chat", history.clone());

        let system: String = "You are a precise assistant. ".repeat(8);
        let inline_text =
            "before answering, restate the constraints in full detail so nothing is forgotten";
        let mut request = bare_request(vec![]);
        request
            .messages
            .push(text_message(MessageRole::System, system.clone()));
        request.messages.extend(history.clone());
        request
            .messages
            .push(text_message(MessageRole::User, inline_text.to_string()));

        let array_estimate = u64::from(wf_llm::estimate_messages(&history));
        let request_estimate = u64::from(wf_llm::estimate_request_tokens(&request));
        assert!(
            request_estimate > array_estimate,
            "system + inline must add overhead: array={array_estimate} request={request_estimate}"
        );
        // Budget sits between the bare array and the full request: only the
        // request-inclusive estimate can cross it.
        let context_limit = array_estimate + (request_estimate - array_estimate) / 2;

        let mut ctx = NodeExecutionContext::new(
            "exec-budget".to_string(),
            "llm1".to_string(),
            StaticNodeType::Llm,
            Value::Null,
            vars,
        )
        .with_node_config(serde_json::json!({
            "profile_id": "mock",
            "context_id": "chat",
            "system_prompt": system,
            "messages": [{
                "role": "user",
                "content": inline_text,
                "id": "inline-1",
                "timestamp": 1
            }],
        }));
        ctx.event_bus = Some(bus.clone());
        let tracker = Arc::new(tokio::sync::Mutex::new(
            wf_execution_shared::TokenUsageTracker::new(0),
        ));
        tracker.lock().await.set_context_limit(context_limit);
        ctx.token_tracker = Some(tracker);

        emit_token_usage_events(&ctx, 85, &request).await;

        let event = sub
            .try_recv()
            .expect("system prompt and inline messages must count toward the budget");
        assert_eq!(event.r#type, EventType::ContextCompressionRequested);
        let tokens_used = event
            .metadata
            .as_ref()
            .and_then(|m| m.get(wf_execution_shared::KEY_TOKENS_USED))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        assert_eq!(
            tokens_used, request_estimate,
            "emission must report the full request estimate, not the bare array"
        );
        assert!(tokens_used > array_estimate);
    }

    #[test]
    fn corrupted_tracker_state_starts_fresh() {
        let vars = Arc::new(dashmap::DashMap::new());
        vars.insert(
            TRACKER_STATE_KEY.to_string(),
            serde_json::json!({"not": "a tracker state"}),
        );
        let ctx = NodeExecutionContext::new(
            "exec-budget".to_string(),
            "llm1".to_string(),
            StaticNodeType::Llm,
            Value::Null,
            vars,
        );
        let mut tracker = wf_execution_shared::TokenUsageTracker::new(0);
        restore_tracker_from_variables(&ctx, &mut tracker);
        assert_eq!(tracker.cumulative_usage().total_tokens, 0);
        assert_eq!(tracker.estimated_total(), 0);
    }
}
