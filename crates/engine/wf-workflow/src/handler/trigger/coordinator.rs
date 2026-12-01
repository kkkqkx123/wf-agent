//! `TriggerCoordinator`: synchronous dispatch of one `TriggerAction` and
//! result shaping into `TriggerExecutionResult`.

use serde_json::Value;
use wf_execution_shared::context::is_internal_variable;
use wf_types::trigger::{TriggerAction, TriggerExecutionResult};
use wf_types::Id;

use crate::error::{WorkflowError, WorkflowResult};
use crate::handler::trigger::context::TriggerContext;
use crate::handler::trigger::events::{emit, emit_with_metadata};
use crate::handler::trigger::script_exec::handle_execute_script;
use crate::handler::trigger::subworkflow::handle_execute_subworkflow;
use crate::trigger::internal;
use wf_types::events::EventType;

/// Synchronous in-graph executor for a `TriggerAction` set.
///
/// Runs inside the owning node and returns inline; unrelated to the
/// event-driven `crate::trigger::TriggerEventListener` async side effects.
pub struct TriggerCoordinator;

impl TriggerCoordinator {
    pub async fn execute(
        action: &TriggerAction,
        trigger_id: &str,
        ctx: &TriggerContext,
    ) -> TriggerExecutionResult {
        let start = wf_common::now();
        let result = match action {
            TriggerAction::StopWorkflowExecution { .. } => handle_stop_workflow(ctx).await,
            TriggerAction::PauseWorkflowExecution { .. } => handle_pause_workflow(ctx).await,
            TriggerAction::ResumeWorkflowExecution { .. } => handle_resume_workflow(ctx).await,
            TriggerAction::SkipNode { node_id } => {
                handle_skip_node(node_id.as_deref().unwrap_or(""), ctx).await
            }
            TriggerAction::SetVariable {
                variable_name,
                value,
            } => handle_set_variable(variable_name, value.clone(), ctx).await,
            TriggerAction::SendNotification { message } => {
                handle_send_notification(message, ctx).await
            }
            TriggerAction::ExecuteTriggeredSubworkflow { .. } => {
                handle_execute_subworkflow(action, ctx).await
            }
            TriggerAction::ExecuteScript { .. } => handle_execute_script(action, ctx).await,
            TriggerAction::SetMessageContext {
                context_id,
                messages,
            } => handle_set_message_context(context_id, messages.clone(), ctx).await,
            TriggerAction::AppendMessageContext {
                context_id,
                messages,
            } => handle_append_message_context(context_id, messages.clone(), ctx).await,
            TriggerAction::FilterMessageContext {
                context_id,
                role,
                exclude,
                custom_filter,
            } => {
                handle_filter_message_context(
                    context_id,
                    role.clone(),
                    exclude.unwrap_or(false),
                    custom_filter.clone(),
                    ctx,
                )
                .await
            }
            // Nested agent executions are an event-driven trigger feature
            // (wf-runtime `AgentTriggerRunner`): message nodes have no parent
            // `AgentLoopEntity` / conversation session / `AgentLoopRegistry`,
            // so no anchored input context or write-back target can be
            // constructed for the child. Kept rejected with the unified
            // matrix error (never silently degraded); the support matrix on
            // `TriggerAction` documents this as unsupported in message nodes.
            TriggerAction::ExecuteTriggeredAgentExecution { .. } => {
                let message = action
                    .rejection_message(wf_types::trigger::TriggerExecutionContext::MessageNode)
                    .unwrap_or_else(|| {
                        format!(
                            "{} is not executable in message nodes",
                            action.action_name()
                        )
                    });
                Err(WorkflowError::ConfigError {
                    node_id: ctx.node_id.clone(),
                    field: "action".to_string(),
                    detail: message,
                })
            }
            // Cold-start actions need the triggering event (or rather its
            // absence): message nodes always run inside an execution and
            // cannot start a fresh run. Same unified-matrix rejection.
            TriggerAction::ExecuteWorkflow { .. } | TriggerAction::ExecuteAgent { .. } => {
                let message = action
                    .rejection_message(wf_types::trigger::TriggerExecutionContext::MessageNode)
                    .unwrap_or_else(|| {
                        format!(
                            "{} is not executable in message nodes",
                            action.action_name()
                        )
                    });
                Err(WorkflowError::ConfigError {
                    node_id: ctx.node_id.clone(),
                    field: "action".to_string(),
                    detail: message,
                })
            }
            // The builtin compression action needs the routed event snapshot:
            // message nodes have no triggering event to read it from.
            TriggerAction::ExecuteContextCompression {} => {
                let message = action
                    .rejection_message(wf_types::trigger::TriggerExecutionContext::MessageNode)
                    .unwrap_or_else(|| {
                        format!(
                            "{} is not executable in message nodes",
                            action.action_name()
                        )
                    });
                Err(WorkflowError::ConfigError {
                    node_id: ctx.node_id.clone(),
                    field: "action".to_string(),
                    detail: message,
                })
            }
        };

        let (result_val, error_val, error_category) = match result {
            Ok(val) => (Some(val), None, None),
            // Keep the routing category next to the message so callers
            // (e.g. the message-node handler) can rebuild a typed failure
            // instead of collapsing every error into a trigger string.
            Err(e) => (
                None,
                Some(e.to_string()),
                Some(crate::error_branch::classify_error(&e)),
            ),
        };

        TriggerExecutionResult {
            trigger_id: Id::from(trigger_id),
            success: error_val.is_none(),
            execution_id: Some(ctx.execution_id.clone()),
            result: result_val,
            error: error_val,
            error_category,
            execution_time: wf_common::now() - start,
        }
    }
}

async fn handle_stop_workflow(ctx: &TriggerContext) -> WorkflowResult<Value> {
    // Publish a typed stop signal; the coordinator loop consumes it.
    if let Some(bus) = &ctx.signal_bus {
        internal::publish_stop_signal(
            bus,
            ctx.execution_id.clone(),
            ctx.execution_id.clone(),
            None,
        );
    }
    emit(
        ctx,
        EventType::ExecutionStopped,
        "workflow_stopped_by_trigger",
    )
    .await;
    Ok(Value::String("workflow_stopped".to_string()))
}

async fn handle_pause_workflow(ctx: &TriggerContext) -> WorkflowResult<Value> {
    // Publish a typed pause signal; the coordinator loop consumes it.
    if let Some(bus) = &ctx.signal_bus {
        internal::publish_pause_signal(
            bus,
            ctx.execution_id.clone(),
            ctx.execution_id.clone(),
            None,
        );
    }
    emit(
        ctx,
        EventType::WorkflowExecutionPaused,
        "workflow_paused_by_trigger",
    )
    .await;
    Ok(Value::String("workflow_paused".to_string()))
}

async fn handle_resume_workflow(ctx: &TriggerContext) -> WorkflowResult<Value> {
    // Publish a typed resume signal; the coordinator loop consumes it.
    if let Some(bus) = &ctx.signal_bus {
        internal::publish_resume_signal(bus, ctx.execution_id.clone(), ctx.execution_id.clone());
    }
    emit(
        ctx,
        EventType::WorkflowExecutionResumed,
        "workflow_resumed_by_trigger",
    )
    .await;
    Ok(Value::String("workflow_resumed".to_string()))
}

async fn handle_skip_node(node_id: &str, ctx: &TriggerContext) -> WorkflowResult<Value> {
    // Publish a typed skip signal; the coordinator loop records the
    // node for skipping at dispatch time.
    if let Some(bus) = &ctx.signal_bus {
        internal::publish_skip_signal(
            bus,
            ctx.execution_id.clone(),
            ctx.execution_id.clone(),
            node_id.to_string(),
        );
    }
    emit_with_metadata(
        ctx,
        EventType::NodeSkipped,
        &format!("node_skipped:{}", node_id),
        &[("node_id", Value::String(node_id.to_string()))],
    )
    .await;
    Ok(serde_json::json!({"skipped_node": node_id}))
}

async fn handle_set_variable(
    var_name: &str,
    var_value: Value,
    ctx: &TriggerContext,
) -> WorkflowResult<Value> {
    // Engine-internal state (loop stacks, message contexts, fork
    // handovers, interaction markers) lives under the reserved `__`
    // prefix; refusing it here keeps SetVariable from corrupting that
    // state (e.g. writing `__msg_ctx__*` directly bypasses the token
    // ledger). Message-context updates must use the dedicated
    // `SetMessageContext` / `AppendMessageContext` actions instead.
    if is_internal_variable(var_name)
        || wf_execution_shared::context::is_system_reserved_variable(var_name)
    {
        return Err(WorkflowError::TriggerError(format!(
            "SetVariable refuses to write reserved variable '{}'; use SetMessageContext/AppendMessageContext for message contexts",
            var_name
        )));
    }
    ctx.variables
        .insert(var_name.to_string(), var_value.clone());
    emit(
        ctx,
        EventType::VariableChanged,
        &format!("variable_set:{}", var_name),
    )
    .await;
    Ok(serde_json::json!({"variable": var_name, "value": var_value}))
}

/// Switch the active view of a named message context (ledger-safe:
/// goes through `message_context::register_context`, which archives the
/// superseded active messages append-only and marks the token ledger
/// dirty so the next read recomputes the estimate).
async fn handle_set_message_context(
    context_id: &str,
    messages: Vec<wf_types::message::Message>,
    ctx: &TriggerContext,
) -> WorkflowResult<Value> {
    crate::message_context::register_context(&ctx.variables, context_id, messages.clone());
    maybe_emit_trigger_writer_compaction(ctx, context_id).await;
    emit_with_metadata(
        ctx,
        EventType::MessageContextUpdated,
        &format!("message_context_set:{}", context_id),
        &[
            ("context_id", Value::String(context_id.to_string())),
            (
                "message_count",
                Value::Number(serde_json::Number::from(messages.len() as u64)),
            ),
        ],
    )
    .await;
    Ok(serde_json::json!({
        "context_id": context_id,
        "message_count": messages.len(),
    }))
}

/// Append messages to a named message context, creating it when absent
/// (ledger-safe incremental append).
async fn handle_append_message_context(
    context_id: &str,
    messages: Vec<wf_types::message::Message>,
    ctx: &TriggerContext,
) -> WorkflowResult<Value> {
    if messages.is_empty() {
        return Ok(serde_json::json!({
            "context_id": context_id,
            "message_count": 0,
        }));
    }
    crate::message_context::append_context(&ctx.variables, context_id, messages.clone());
    maybe_emit_trigger_writer_compaction(ctx, context_id).await;
    emit_with_metadata(
        ctx,
        EventType::MessageContextUpdated,
        &format!("message_context_appended:{}", context_id),
        &[
            ("context_id", Value::String(context_id.to_string())),
            (
                "message_count",
                Value::Number(serde_json::Number::from(messages.len() as u64)),
            ),
        ],
    )
    .await;
    Ok(serde_json::json!({
        "context_id": context_id,
        "appended": messages.len(),
    }))
}

/// Filter a named message context by role and/or text content through
/// the shared stateless operation, with the same ledger-safe write-back.
/// Filtered-out messages leave the active view but stay in the
/// append-only archive, so the operation is undoable via history
/// restore and never loses checkpointed history.
async fn handle_filter_message_context(
    context_id: &str,
    role: Option<wf_types::message::MessageRole>,
    exclude: bool,
    custom_filter: Option<String>,
    ctx: &TriggerContext,
) -> WorkflowResult<Value> {
    let messages = crate::message_context::get_context(&ctx.variables, context_id);
    let operation = wf_types::message::MessageOperationConfig::Filter(
        wf_types::message::FilterMessageOperation {
            role,
            exclude: Some(exclude),
            custom_filter,
        },
    );
    let (result, stats) = wf_execution_shared::message_ops::apply(&messages, &operation);
    crate::message_context::register_context(&ctx.variables, context_id, result);
    maybe_emit_trigger_writer_compaction(ctx, context_id).await;
    emit_with_metadata(
        ctx,
        EventType::MessageContextUpdated,
        &format!("message_context_filtered:{}", context_id),
        &[
            ("context_id", Value::String(context_id.to_string())),
            (
                "message_count",
                Value::Number(serde_json::Number::from(stats.total_after as u64)),
            ),
        ],
    )
    .await;
    Ok(serde_json::json!({
        "context_id": context_id,
        "removed": stats.removed,
        "message_count": stats.total_after,
    }))
}

async fn handle_send_notification(message: &str, ctx: &TriggerContext) -> WorkflowResult<Value> {
    emit_with_metadata(
        ctx,
        EventType::NotificationSent,
        &format!("notification:{}", message),
        &[("message", Value::String(message.to_string()))],
    )
    .await;
    Ok(serde_json::json!({"sent": true, "message": message}))
}

async fn maybe_emit_trigger_writer_compaction(ctx: &TriggerContext, context_id: &str) {
    if context_id.is_empty() {
        return;
    }
    if crate::message_context::compression_depth(&ctx.variables) > 0 {
        return;
    }
    let Some(ref bus) = ctx.event_bus else {
        return;
    };
    let active = crate::message_context::get_context(&ctx.variables, context_id);
    if active.is_empty() {
        return;
    }
    let tracker_state: Option<wf_execution_shared::TokenTrackerState> = ctx
        .variables
        .get(crate::handler::llm::token_budget::TRACKER_STATE_KEY)
        .and_then(|entry| serde_json::from_value(entry.clone()).ok());
    let context_limit = tracker_state.map(|s| s.context_limit).unwrap_or(0);
    if context_limit == 0 {
        return;
    }
    let mut tracker = wf_execution_shared::TokenUsageTracker::new(0);
    tracker.set_context_limit(context_limit);
    if let Some(state) = ctx.variables.get(crate::handler::llm::token_budget::TRACKER_STATE_KEY).and_then(|entry| serde_json::from_value(entry.clone()).ok()) {
        tracker.restore(state);
    }
    let bias = tracker.calibration_bias();
    let limits = wf_execution_shared::resolve_effective_compaction_limits(ctx.compaction_limits.clone());
    let stable = wf_execution_shared::stable_projection(&active);
    let estimated = wf_execution_shared::hot_estimate_with_shared_dynamic(stable, 0, bias);
    let version = crate::message_context::array_version(&ctx.variables, context_id);
    if !crate::message_context::should_emit_compression(&ctx.variables, context_id, version) {
        return;
    }
    let window = crate::message_context::window_for_limit(context_limit);
    let (plan_items, plan_directive) = if window == 0 {
        if !wf_execution_shared::should_emit_workflow_hot(estimated, context_limit, &limits, false) {
            return;
        }
        let fallback = wf_execution_shared::forced_stateless_plan(&active, estimated, context_limit, &limits, version);
        (fallback, String::new())
    } else {
        crate::message_context::sync_array_blocks(&ctx.variables, context_id, window, &limits);
        let state = crate::message_context::compaction_state(&ctx.variables, context_id);
        let decision = wf_execution_shared::decide_compaction(estimated, &state, &limits);
        let aggressive = matches!(decision, wf_execution_shared::CompactionDecision::Compact { aggressive } if aggressive)
            || matches!(decision, wf_execution_shared::CompactionDecision::Handoff { .. });
        match decision {
            wf_execution_shared::CompactionDecision::Hold => return,
            wf_execution_shared::CompactionDecision::DropOldestActive => {
                crate::message_context::drop_oldest_active_block(&ctx.variables, context_id);
                return;
            }
            wf_execution_shared::CompactionDecision::Handoff { .. }
            | wf_execution_shared::CompactionDecision::Compact { .. } => {
                let (history, seqs) = crate::message_context::history_with_seqs(&ctx.variables, context_id);
                let active_seqs = crate::message_context::active_seqs(&ctx.variables, context_id);
                let view = crate::message_context::synthetic_view_for_active(&active, &active_seqs, &state);
                let plan = wf_execution_shared::build_plan(&state, &view, &active, &history, &seqs, estimated, &limits, aggressive);
                if plan.is_empty() {
                    let fallback = wf_execution_shared::forced_stateless_plan(&active, estimated, context_limit, &limits, version);
                    crate::message_context::set_pending_compaction(&ctx.variables, context_id, Vec::new(), plan.drops.clone());
                    (fallback, String::new())
                } else {
                    crate::message_context::set_pending_compaction(&ctx.variables, context_id, plan.items.clone(), plan.drops.clone());
                    (plan.items, plan.directive.unwrap_or_default())
                }
            }
        }
    };
    let emission = wf_execution_shared::UnifiedEmission {
        target: context_id,
        tokens_used: estimated,
        token_limit: context_limit,
        array_version: version,
        forced: false,
        messages: &active,
        plan: &plan_items,
        directive: &plan_directive,
        execution_id: &ctx.execution_id,
        agent_loop_id: None,
        static_defs: &ctx.hook_definitions,
    };
    let cancel = ctx.cancellation.clone().unwrap_or_default();
    let (outcome, event) = wf_execution_shared::dispatch_unified_emission(
        ctx.hook_handler_registry.as_deref(),
        Some(bus),
        &emission,
        cancel,
    )
    .await;
    let _ = bus.publish_logged(
        event,
        &format!("workflow={} trigger={} compression-requested", ctx.execution_id, context_id),
    );
    match wf_execution_shared::disposition_for_outcome(&outcome) {
        wf_execution_shared::CompactionOutcomeDisposition::AnchorFlight => {
            tracker.reset_no_taker(context_id);
        }
        wf_execution_shared::CompactionOutcomeDisposition::ClearWithoutStreak
        | wf_execution_shared::CompactionOutcomeDisposition::ClearWithStreak => {
            crate::message_context::clear_pending_compaction(&ctx.variables, context_id);
        }
    }
    crate::message_context::mark_compression_emitted(&ctx.variables, context_id, version);
    if matches!(
        wf_execution_shared::disposition_for_outcome(&outcome),
        wf_execution_shared::CompactionOutcomeDisposition::AnchorFlight
    ) {
        tracker.begin_compression_flight(context_id, version, false);
    }
    if let Ok(value) = serde_json::to_value(tracker.state()) {
        ctx.variables.insert(crate::handler::llm::token_budget::TRACKER_STATE_KEY.to_string(), value);
    }
    if let Some(ref metrics) = ctx.metrics {
        metrics.compaction().record_plan_emitted(if plan_items.is_empty() { "legacy" } else { "plan" }, false);
    }
}
