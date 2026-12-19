use std::sync::Arc;

use serde_json::Value;
use tokio_util::sync::CancellationToken;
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

pub(crate) fn coalesced_by_flight(
    tracker: &mut wf_execution_shared::TokenUsageTracker,
    variables: &dashmap::DashMap<String, serde_json::Value>,
    context_id: &str,
    version: u64,
) -> bool {
    let anchored = tracker
        .compression_flight(context_id)
        .is_some_and(|flight| wf_execution_shared::check_anchor(flight.version, version));
    if !anchored {
        return false;
    }
    let timeout_ms = wf_execution_shared::effective_settle_timeout_ms(None);
    if tracker
        .take_expired_flight(context_id, wf_common::now(), timeout_ms)
        .is_some()
    {
        message_context::clear_pending_compaction(variables, context_id);
        persist_tracker_state_for(variables, tracker);
        return false;
    }
    true
}

fn persist_tracker_state_for(
    variables: &dashmap::DashMap<String, serde_json::Value>,
    tracker: &wf_execution_shared::TokenUsageTracker,
) {
    if let Ok(value) = serde_json::to_value(tracker.state()) {
        variables.insert(TRACKER_STATE_KEY.to_string(), value);
    }
}

/// Apply one emission outcome to variable-map pending state and tracker
/// backpressure. Marks the version emitted, then follows the shared
/// disposition: anchored flights reset the no-taker streak, denied signals
/// clear pending without a streak, missing takers clear pending and count
/// the streak. Forced safety-net emissions report through the forced
/// no-taker channel so missing-service wording stays distinct.
/// Persists the tracker for checkpoint symmetry.
/// Returns whether the flight was anchored.
pub(crate) fn apply_workflow_disposition(
    variables: &dashmap::DashMap<String, serde_json::Value>,
    tracker: &mut wf_execution_shared::TokenUsageTracker,
    context_id: &str,
    outcome: &wf_execution_shared::CompressionSignalOutcome,
    version: u64,
    forced: bool,
) -> bool {
    use wf_execution_shared::SignalDisposition;
    message_context::mark_compression_emitted(variables, context_id, version);
    let anchored = match wf_execution_shared::classify_signal_outcome(outcome) {
        SignalDisposition::AnchorFlight => {
            tracker.reset_no_taker(context_id);
            tracker.begin_compression_flight(context_id, version, forced);
            true
        }
        SignalDisposition::ClearWithoutStreak => {
            message_context::clear_pending_compaction(variables, context_id);
            false
        }
        SignalDisposition::ClearWithStreak => {
            message_context::clear_pending_compaction(variables, context_id);
            let streak = tracker.record_no_taker(context_id);
            if forced {
                wf_execution_shared::report_forced_no_taker(context_id, streak);
            } else {
                wf_execution_shared::report_no_taker(context_id, version, streak);
            }
            false
        }
    };
    persist_tracker_state_for(variables, tracker);
    anchored
}

struct ArrayPlan {
    items: Vec<wf_execution_shared::CompactionPlanItem>,
    drops: Vec<String>,
    aggressive: bool,
    legacy: bool,
    directive: String,
    capped: bool,
}

fn engine_for_ctx(
    ctx: &NodeExecutionContext,
) -> std::sync::Arc<dyn wf_execution_shared::CompactionEngine> {
    engine_or_builtin(ctx.compaction_engine.as_ref())
}

pub(crate) fn engine_or_builtin(
    engine: Option<&Arc<dyn wf_execution_shared::CompactionEngine>>,
) -> Arc<dyn wf_execution_shared::CompactionEngine> {
    if let Some(engine) = engine {
        engine.clone()
    } else {
        Arc::new(wf_execution_shared::compaction::builtin::BuiltinEngine)
    }
}

/// Shared inputs for array-plan decisions on one context.
///
/// Planning (`plan_with_engine_on_variables`) and finalization
/// (`finalize_decided_plan`) always run on the same variable store,
/// execution, context identity, limits and version. Bundling them keeps
/// every emission site (reader, writer, trigger) on the same contract
/// instead of repeating five arguments at each call.
pub(crate) struct ArrayPlanInputs<'a> {
    /// Variable store carrying the context blocks.
    pub variables: &'a Arc<dashmap::DashMap<String, Value>>,
    /// Execution the plan belongs to.
    pub execution_id: &'a wf_types::Id,
    /// Context the arrays belong to.
    pub context_id: &'a str,
    /// Model window the plan is budgeted against.
    pub context_limit: u64,
    /// Compaction generation; guards against stale write-backs.
    pub version: u64,
    /// Array shaping limits.
    pub limits: &'a wf_types::config::limits::CompactionLimits,
    /// Token-estimation config frozen for this array (from the node
    /// request on reader paths, from the stored compaction state on
    /// writer paths). Every plan count derives its estimator from it.
    pub token_estimation: Option<wf_types::llm::TokenEstimationConfig>,
}

/// Engine decision for one named array over variable-map state.
/// Node and trigger emitters share this path so custom engines apply on
/// every emission site instead of the trigger path bypassing them.
async fn plan_with_engine_on_variables(
    inputs: &ArrayPlanInputs<'_>,
    engine: &Arc<dyn wf_execution_shared::CompactionEngine>,
    hot: u64,
    window: u64,
    cancel: &CancellationToken,
) -> Option<ArrayPlan> {
    let variables = inputs.variables;
    let execution_id = inputs.execution_id;
    let context_id = inputs.context_id;
    let context_limit = inputs.context_limit;
    let version = inputs.version;
    let limits = inputs.limits;
    let active = message_context::get_context(variables, context_id);
    if active.is_empty() {
        return None;
    }
    let pre_state = message_context::compaction_state(variables, context_id);
    match wf_execution_shared::decide_compaction(hot, &pre_state, limits) {
        wf_execution_shared::CompactionDecision::Hold => return None,
        wf_execution_shared::CompactionDecision::DropOldestActive => {
            message_context::drop_oldest_active_block(variables, context_id);
            return None;
        }
        wf_execution_shared::CompactionDecision::Handoff { .. } => {
            return build_compact_plan(variables, context_id, hot, limits, true);
        }
        wf_execution_shared::CompactionDecision::Compact { .. } => {}
    }
    let (history, seqs) = message_context::history_with_seqs(variables, context_id);
    let active_seq_list = message_context::active_seqs(variables, context_id);
    let state = message_context::compaction_state(variables, context_id);
    let view = message_context::synthetic_view_for_active(&active, &active_seq_list, &state);
    let fold_anchors = message_context::context_anchors(variables, context_id);
    let estimator = inputs
        .token_estimation
        .as_ref()
        .map(wf_llm::TokenEstimator::from_config)
        .unwrap_or_default();
    let call = wf_execution_shared::CompactionCall {
        execution_id,
        messages: &active,
        history: &history,
        seqs: &seqs,
        fold_anchors: &fold_anchors,
        view: &view,
        state: &state,
        limits,
        hot_tokens: hot,
        estimator: &estimator,
        window_tokens: window,
        context_limit,
        version,
        cancel,
    };
    let sink = wf_execution_shared::TracingProgressSink::new(engine.name(), execution_id);
    let outcome = engine.compact_if_needed(&call, &sink).await.ok()??;
    match outcome {
        wf_execution_shared::CompactionOutcome::Noop => None,
        wf_execution_shared::CompactionOutcome::View(plan) => {
            let directive = match wf_execution_shared::compaction::sanitize_directive(
                plan.directive.as_deref(),
            ) {
                Ok(value) => value.unwrap_or_default(),
                Err(_) => return None,
            };
            let legacy = plan.items.is_empty();
            Some(ArrayPlan {
                items: plan.items,
                drops: plan.drops,
                aggressive: plan.aggressive,
                legacy,
                directive,
                capped: plan.capped,
            })
        }
        wf_execution_shared::CompactionOutcome::Replace(replacement) => {
            let proof = wf_execution_shared::validate_replacement(
                engine.name(),
                engine.capabilities(),
                &call,
                replacement.as_ref(),
                wf_execution_shared::R_MIN_RANGE_DEFAULT,
            );
            match proof {
                Ok(_) => {
                    match apply_engine_replacement(variables, context_id, replacement.as_ref()) {
                        Some(pruned) if !pruned.is_empty() => {
                            tracing::info!(
                                context_id = %context_id,
                                pruned = ?pruned,
                                "compaction replacement pruned {} fold segments",
                                pruned.len()
                            );
                        }
                        None => {
                            tracing::warn!(
                                context_id = %context_id,
                                "compaction replacement covered by settled anchors; rejected"
                            );
                        }
                        _ => {}
                    }
                }
                Err(e) => {
                    tracing::warn!("compaction replacement rejected: {e}");
                }
            }
            None
        }
    }
}

fn apply_engine_replacement(
    variables: &dashmap::DashMap<String, serde_json::Value>,
    context_id: &str,
    replacement: &wf_execution_shared::Replacement,
) -> Option<Vec<String>> {
    message_context::apply_engine_replacement(variables, context_id, replacement)
}

fn build_compact_plan(
    variables: &dashmap::DashMap<String, serde_json::Value>,
    context_id: &str,
    hot: u64,
    limits: &wf_types::config::limits::CompactionLimits,
    aggressive: bool,
) -> Option<ArrayPlan> {
    let single = wf_execution_shared::is_single_summary_strategy(
        &wf_execution_shared::compaction_strategy_name(limits),
    );
    if single {
        return Some(ArrayPlan {
            items: Vec::new(),
            drops: Vec::new(),
            aggressive: false,
            legacy: true,
            directive: String::new(),
            capped: false,
        });
    }
    let (history, seqs) = message_context::history_with_seqs(variables, context_id);
    let active = message_context::get_context(variables, context_id);
    let active_seq_list = message_context::active_seqs(variables, context_id);
    let state = message_context::compaction_state(variables, context_id);
    let view = message_context::synthetic_view_for_active(&active, &active_seq_list, &state);
    // The stored frozen scale (prepare_array_plan froze the inputs
    // config before planning), read back through the shared accessor.
    let estimator = message_context::context_estimator(variables, context_id);
    let plan = wf_execution_shared::build_plan(
        &state, &view, &active, &history, &seqs, hot, limits, aggressive, &estimator,
    );
    if plan.is_empty() {
        return None;
    }
    if aggressive
        && hot.saturating_sub(plan.freed_tokens) >= state.thresholds.t_hard
        && state.thresholds.t_hard > 0
    {
        return None;
    }
    let legacy = plan.items.is_empty();
    Some(ArrayPlan {
        items: plan.items,
        drops: plan.drops,
        aggressive,
        legacy,
        directive: plan.directive.unwrap_or_default(),
        capped: plan.capped,
    })
}

/// Record a capped round on the shared metrics registry. Single home so
/// reader, writer and trigger emitters count truncations identically.
fn record_plan_capped_shared(metrics: Option<&Arc<wf_metrics::MetricsRegistry>>) {
    if let Some(metrics) = metrics {
        metrics.compaction().record_plan_capped();
    }
}

/// Fold one decided plan into its emission shape: count a capped round,
/// fall back to the stateless plan for legacy decisions and store the
/// pending copy for the write-back. Single home for the reader, writer
/// and trigger window branches so the fallback and pending contract
/// cannot drift between emission sites.
fn finalize_decided_plan(
    inputs: &ArrayPlanInputs<'_>,
    context_messages: &[wf_types::message::Message],
    estimated: u64,
    decided: ArrayPlan,
    metrics: Option<&Arc<wf_metrics::MetricsRegistry>>,
) -> (Vec<wf_execution_shared::CompactionPlanItem>, bool, String) {
    let variables = inputs.variables;
    let context_id = inputs.context_id;
    let context_limit = inputs.context_limit;
    let version = inputs.version;
    let limits = inputs.limits;
    let ArrayPlan {
        items,
        drops,
        aggressive,
        legacy,
        directive,
        capped,
    } = decided;
    if capped {
        record_plan_capped_shared(metrics);
    }
    if legacy {
        let estimator = inputs
            .token_estimation
            .as_ref()
            .map(wf_llm::TokenEstimator::from_config)
            .unwrap_or_default();
        let fallback = wf_execution_shared::forced_stateless_plan(
            context_messages,
            estimated,
            context_limit,
            limits,
            version,
            &estimator,
        );
        message_context::set_pending_compaction(variables, context_id, Vec::new(), drops);
        (fallback, aggressive, directive)
    } else {
        message_context::set_pending_compaction(variables, context_id, items.clone(), drops);
        let directive_out = directive.clone();
        (items, aggressive, directive_out)
    }
}

/// Shared window branch for every workflow emission site: the unknown
/// window stateless fallback plus the synced engine plan with its pending
/// write-back. Returns the emission items with their aggressiveness and
/// directive, or `None` when the array holds this round.
pub(crate) async fn prepare_array_plan(
    inputs: &ArrayPlanInputs<'_>,
    engine: &Arc<dyn wf_execution_shared::CompactionEngine>,
    context_messages: &[wf_types::message::Message],
    hot: u64,
    window: u64,
    cancel: &CancellationToken,
    metrics: Option<&Arc<wf_metrics::MetricsRegistry>>,
) -> Option<(Vec<wf_execution_shared::CompactionPlanItem>, bool, String)> {
    let variables = inputs.variables;
    let context_id = inputs.context_id;
    let limits = inputs.limits;
    if wf_execution_shared::unknown_window_holds(window, false) {
        return None;
    }
    // Window establishment freezes the estimator scale for the array
    // (a changed config recomputes sizes from storage), then sync and
    // planning measure on that frozen scale.
    message_context::freeze_context_estimator(
        variables,
        context_id,
        inputs.token_estimation.as_ref(),
    );
    message_context::sync_array_blocks(variables, context_id, window, limits);
    let decided = plan_with_engine_on_variables(inputs, engine, hot, window, cancel).await?;
    Some(finalize_decided_plan(
        inputs,
        context_messages,
        hot,
        decided,
        metrics,
    ))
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
    // One estimator for the whole emission: the request estimate and
    // every stable projection it is subtracted from share the scale the
    // request itself was assembled with.
    let estimator = wf_llm::estimator_for_request(request);
    let request_estimate = u64::from(wf_llm::estimate_request_tokens_with(request, &estimator));
    let read_stable = wf_execution_shared::stable_projection(
        &message_context::get_context(&ctx.variables, read_context_id(config)),
        &estimator,
    );
    let bias = tracker.calibration_bias();
    for context_id in declared_contexts(config) {
        let context_messages = message_context::get_context(&ctx.variables, &context_id);
        if context_messages.is_empty() {
            // No named array to compress: nothing to write back to.
            continue;
        }
        let stable = wf_execution_shared::stable_projection(&context_messages, &estimator);
        let estimated =
            wf_execution_shared::reader_hot(stable, request_estimate, read_stable, bias);
        let version = message_context::array_version(&ctx.variables, &context_id);
        let limits =
            wf_execution_shared::resolve_effective_compaction_limits(ctx.compaction_limits.clone());
        let version_guard =
            message_context::should_emit_compression(&ctx.variables, &context_id, version);
        if !wf_execution_shared::regular_emit_allowed(
            version_guard,
            crate::message_context::compression_depth(&ctx.variables),
            context_limit,
        ) {
            continue;
        }
        if coalesced_by_flight(&mut tracker, &ctx.variables, &context_id, version) {
            continue;
        }
        let window = message_context::window_for_limit(context_limit);
        let engine = engine_for_ctx(ctx);
        let cancel = ctx.cancellation.clone().unwrap_or_default();
        let inputs = ArrayPlanInputs {
            variables: &ctx.variables,
            execution_id: &ctx.execution_id,
            context_id: &context_id,
            context_limit,
            version,
            limits: &limits,
            token_estimation: request.token_estimation.clone(),
        };
        let Some((stateless_plan, plan_aggressive, plan_directive)) = prepare_array_plan(
            &inputs,
            &engine,
            &context_messages,
            estimated,
            window,
            &cancel,
            ctx.metrics.as_ref(),
        )
        .await
        else {
            continue;
        };
        {
            let emission = wf_execution_shared::CompressionSignalRequest {
                target: &context_id,
                tokens_used: estimated,
                token_limit: context_limit,
                array_version: version,
                forced: false,
                messages: &context_messages,
                plan: &stateless_plan,
                directive: &plan_directive,
                token_estimation: request.token_estimation.as_ref(),
                execution_id: &ctx.execution_id,
                agent_loop_id: None,
                static_defs: &ctx.hook_definitions,
            };
            let (outcome, mut event) = wf_execution_shared::deliver_compression_signal(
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
            if let wf_execution_shared::CompressionSignalOutcome::Vetoed { reason } = &outcome {
                tracing::warn!(
                    execution_id = %ctx.execution_id,
                    node_id = %ctx.node_id,
                    target = %context_id,
                    reason = %reason,
                    "compression signal vetoed; flight not anchored"
                );
            }
            apply_workflow_disposition(
                &ctx.variables,
                &mut tracker,
                &context_id,
                &outcome,
                version,
                false,
            );
            if let Some(ref metrics) = ctx.metrics {
                metrics.compaction().record_plan_emitted(
                    if stateless_plan.is_empty() {
                        "legacy"
                    } else {
                        "plan"
                    },
                    plan_aggressive,
                );
            }
        }
    }
}

/// Writer-side compaction emission for non-LLM nodes that grow named arrays.
///
/// Reader-side emission lives in [`emit_token_usage_events`] (request
/// overhead included, settle follows at the next LLM node). Writers
/// (agent-loop export, context-processor rewrite, join aggregation) carry
/// no request overhead, so the hot estimate is the stable projection plus
/// the calibration bias only. Writers never settle: they only emit and
/// anchor the flight, the next LLM reader settles before assembling its
/// request. Nested compression runs and unknown budgets emit nothing.
pub async fn maybe_emit_writer_compaction(ctx: &NodeExecutionContext, context_ids: &[String]) {
    if crate::message_context::compression_depth(&ctx.variables) > 0 {
        return;
    }
    let (Some(ref tracker), Some(ref bus)) = (&ctx.token_tracker, &ctx.event_bus) else {
        return;
    };
    let mut tracker = tracker.lock().await;
    if tracker.context_limit() == 0 {
        restore_tracker_from_variables(ctx, &mut tracker);
    }
    let context_limit = tracker.context_limit();
    if context_limit == 0 {
        return;
    }
    let bias = tracker.calibration_bias();
    let limits =
        wf_execution_shared::resolve_effective_compaction_limits(ctx.compaction_limits.clone());
    for context_id in context_ids {
        if context_id.is_empty() {
            continue;
        }
        let context_messages = message_context::get_context(&ctx.variables, context_id);
        if context_messages.is_empty() {
            continue;
        }
        // Writers carry no request: the scale is the one the array
        // froze at its last reader-side window establishment.
        let estimator = message_context::context_estimator(&ctx.variables, context_id);
        let stable = wf_execution_shared::stable_projection(&context_messages, &estimator);
        let estimated = wf_execution_shared::writer_hot(stable, bias);
        let version = message_context::array_version(&ctx.variables, context_id);
        let version_guard =
            message_context::should_emit_compression(&ctx.variables, context_id, version);
        if !wf_execution_shared::regular_emit_allowed(
            version_guard,
            crate::message_context::compression_depth(&ctx.variables),
            context_limit,
        ) {
            continue;
        }
        if coalesced_by_flight(&mut tracker, &ctx.variables, context_id, version) {
            continue;
        }
        let window = message_context::window_for_limit(context_limit);
        let engine = engine_for_ctx(ctx);
        let cancel = ctx.cancellation.clone().unwrap_or_default();
        let token_estimation =
            message_context::compaction_state(&ctx.variables, context_id).token_estimation;
        let inputs = ArrayPlanInputs {
            variables: &ctx.variables,
            execution_id: &ctx.execution_id,
            context_id,
            context_limit,
            version,
            limits: &limits,
            token_estimation: token_estimation.clone(),
        };
        let Some((stateless_plan, plan_aggressive, plan_directive)) = prepare_array_plan(
            &inputs,
            &engine,
            &context_messages,
            estimated,
            window,
            &cancel,
            ctx.metrics.as_ref(),
        )
        .await
        else {
            continue;
        };
        let emission = wf_execution_shared::CompressionSignalRequest {
            target: context_id,
            tokens_used: estimated,
            token_limit: context_limit,
            array_version: version,
            forced: false,
            messages: &context_messages,
            plan: &stateless_plan,
            directive: &plan_directive,
            token_estimation: token_estimation.as_ref(),
            execution_id: &ctx.execution_id,
            agent_loop_id: None,
            static_defs: &ctx.hook_definitions,
        };
        let (outcome, event) = wf_execution_shared::deliver_compression_signal(
            ctx.hook_handler_registry.as_deref(),
            ctx.event_bus.as_deref(),
            &emission,
            ctx.cancellation.clone().unwrap_or_default(),
        )
        .await;
        bus.publish_logged(
            event,
            &format!(
                "workflow={} node={} compression-requested",
                ctx.execution_id, ctx.node_id
            ),
        )
        .ok();
        if let wf_execution_shared::CompressionSignalOutcome::Vetoed { reason } = &outcome {
            tracing::warn!(
                execution_id = %ctx.execution_id,
                node_id = %ctx.node_id,
                target = %context_id,
                reason = %reason,
                "writer compression signal vetoed; flight not anchored"
            );
        }
        apply_workflow_disposition(
            &ctx.variables,
            &mut tracker,
            context_id,
            &outcome,
            version,
            false,
        );
        if let Some(ref metrics) = ctx.metrics {
            metrics.compaction().record_plan_emitted(
                if stateless_plan.is_empty() {
                    "legacy"
                } else {
                    "plan"
                },
                plan_aggressive,
            );
        }
    }
}

/// Coordinator fallback for long writer chains without a reader: after one
/// node completes, check every stored array once with the writer emission.
/// The per-version guard keeps it to one emission per version, so chains
/// that never declare a reader still cannot grow silently.
pub async fn maybe_emit_post_node_compaction(ctx: &NodeExecutionContext) {
    if message_context::compression_depth(&ctx.variables) > 0 {
        return;
    }
    if ctx.token_tracker.is_none() || ctx.event_bus.is_none() {
        return;
    }
    let ids = message_context::list_context_ids(&ctx.variables);
    if ids.is_empty() {
        return;
    }
    maybe_emit_writer_compaction(ctx, &ids).await;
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
        // Graduated settle rule shared with the agent waiter: version
        // advance continues and resets the streak, cancellation aborts,
        // other terminals warn and continue until the streak escalates.
        // Only the escalated terminal parks (workflow keeps its
        // classified-failure product form, the agent keeps its pause form).
        match outcome {
            wf_execution_shared::context_store::CompressionSettleOutcome::VersionAdvanced => {
                let guard = tracker.clone();
                let mut locked = guard.lock().await;
                locked.reset_settle_failure(&target);
                persist_tracker_state(ctx, &locked);
            }
            wf_execution_shared::context_store::CompressionSettleOutcome::Cancelled => {
                return Err(crate::error::WorkflowError::NodeFailure {
                    node_id: ctx.node_id.clone(),
                    category:
                        wf_types::workflow::error_branch::NodeErrorCategory::CancelledInterrupted,
                    detail: "aborted while waiting for compression".to_string(),
                    failure_source: wf_types::workflow::error_branch::NodeFailureSource::Handler,
                });
            }
            _ => {
                let message =
                    wf_execution_shared::settle_parking_message(&target, version, &outcome);
                let guard = tracker.clone();
                let mut locked = guard.lock().await;
                let (streak, escalate) = locked.record_settle_failure_should_escalate(&target);
                locked.end_compression_flight(&target, version);
                if escalate {
                    locked.reset_settle_failure(&target);
                    persist_tracker_state(ctx, &locked);
                    drop(locked);
                    let message = message.unwrap_or_else(|| {
                        wf_execution_shared::still_over_budget_park_message(&target, streak)
                    });
                    pause_for_compression_failure(ctx, &message);
                    return Err(compression_failure(ctx, message));
                }
                persist_tracker_state(ctx, &locked);
                drop(locked);
                if let Some(message) = message {
                    tracing::warn!(
                        execution_id = %ctx.execution_id,
                        node_id = %ctx.node_id,
                        target = %target,
                        streak = streak,
                        "{message}; continuing without compression"
                    );
                }
            }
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
    let refined = wf_execution_shared::context_store::refine_request_estimate(
        gateway,
        request,
        context_limit,
        ctx.cancellation.clone(),
    )
    .await;
    let estimated = refined.tokens;
    let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
    let warned_version = declared_contexts(config)
        .iter()
        .map(|id| message_context::array_version(&ctx.variables, id))
        .max()
        .unwrap_or(0);
    let mut tracker = tracker.lock().await;
    if estimated > context_limit && tracker.consume_preflight_warning(warned_version) {
        if let Some(ref bus) = ctx.event_bus {
            let mut event = wf_execution_shared::context_store::build_preflight_warning_event(
                &ctx.execution_id,
                Some(&ctx.node_id),
                &refined,
                context_limit,
            );
            let estimator = wf_llm::estimator_for_request(request);
            let array_details: Vec<Value> = declared_contexts(config)
                .iter()
                .map(|id| {
                    let msgs = message_context::get_context(&ctx.variables, id);
                    serde_json::json!({
                        "context_id": id,
                        "tokens": wf_execution_shared::stable_projection(&msgs, &estimator),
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
        let estimator = wf_llm::estimator_for_request(request);
        let prompt_est = wf_llm::estimate_request_tokens_with(request, &estimator);
        let completion_est = estimator.estimate_text(completion) as u32;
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
            request_limits: None,
            generation: None,
            tools: None,
            tool_call_protocol: None,
            locked_tool_call_protocol: None,
            execution_id: None,
            stream: None,
            dead_loop_detection: None,
            timeout_ms: None,
            prompt_caching: None,
            token_estimation: None,
            cached_content: None,
            extra_headers: None,
            conversation: None,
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

    #[tokio::test]
    async fn writer_emission_fires_once_per_version_without_request_overhead() {
        wf_execution_shared::set_process_compaction_limits(
            wf_execution_shared::builtin_compaction_limits(),
        );
        let bus = Arc::new(EventBus::new(16));
        let mut sub = bus.subscribe();
        let vars = Arc::new(dashmap::DashMap::new());
        message_context::append_context(
            &vars,
            "chat",
            vec![
                text_message(MessageRole::User, "first".to_string()),
                text_message(MessageRole::User, "second".to_string()),
            ],
        );
        let mut ctx = NodeExecutionContext::new(
            "exec-writer".to_string(),
            "join1".to_string(),
            StaticNodeType::Join,
            Value::Null,
            vars,
        );
        ctx.event_bus = Some(bus.clone());
        let tracker = Arc::new(tokio::sync::Mutex::new(
            wf_execution_shared::TokenUsageTracker::new(0),
        ));
        tracker.lock().await.set_context_limit(1);
        ctx.token_tracker = Some(tracker);
        maybe_emit_writer_compaction(&ctx, &["chat".to_string()]).await;
        let event = sub.try_recv().expect("over-budget writer array must emit");
        assert_eq!(event.r#type, EventType::ContextCompressionRequested);
        maybe_emit_writer_compaction(&ctx, &["chat".to_string()]).await;
        assert!(sub.try_recv().is_err(), "same version must not re-emit");
    }
}
