//! Hook audit event publication (record channel).
//!
//! Hook delivery is a synchronous fire ([`crate::hooks::fire()`]): handlers
//! settle first, then the `HOOK_TRIGGERED` event published here follows as
//! the audit copy. Persistence, external subscriptions and user trigger
//! template matching consume it, but no functional delivery depends on it:
//! a matching trigger always starts after the handler barrier while its
//! completion is not awaited by the engine.

use std::collections::HashMap;

use serde_json::Value;
use wf_core::condition::ConditionEvaluator;
use wf_core::event::EventBus;
use wf_types::events::{BaseEvent, EventType};
use wf_types::Id;

use crate::error::{ExecutionSharedError, ExecutionSharedResult};
use crate::hooks::fire::HandlerResult;
use crate::hooks::types::{HookContext, HookDefinition};

/// Hooks of `hook_type` that are enabled, sorted by priority descending.
pub fn filter_and_sort_hooks(hooks: &[HookDefinition], hook_type: &str) -> Vec<HookDefinition> {
    let mut filtered: Vec<_> = hooks
        .iter()
        .filter(|h| h.hook_type == hook_type && h.enabled)
        .cloned()
        .collect();
    filtered.sort_by_key(|h| std::cmp::Reverse(h.priority));
    filtered
}

/// Evaluate the hook condition against the hook context data.
pub fn evaluate_hook_condition(
    condition: Option<&str>,
    context: &HashMap<String, Value>,
) -> ExecutionSharedResult<bool> {
    match condition {
        None => Ok(true),
        Some(cond) => ConditionEvaluator::evaluate(cond, context)
            .map_err(|e| ExecutionSharedError::ConditionError(e.to_string())),
    }
}

/// Enabled `create_checkpoint` definitions of `hook_type`, in config order.
fn opted_in_definitions<'a>(
    hooks: &'a [HookDefinition],
    hook_type: &str,
) -> Vec<&'a HookDefinition> {
    hooks
        .iter()
        .filter(|h| h.hook_type == hook_type && h.enabled && h.create_checkpoint == Some(true))
        .collect()
}

/// Whether any enabled hook definition of `hook_type` opts in via
/// `create_checkpoint`.
pub fn hook_opted_in(hooks: &[HookDefinition], hook_type: &str) -> bool {
    !opted_in_definitions(hooks, hook_type).is_empty()
}

/// Whether an opted-in definition actually fired: its id passed evaluation
/// in the associated fire (see `FireSummary::matched_hook_ids`). A
/// condition-filtered opt-in requests no snapshot.
pub fn hook_opted_in_fired(
    hooks: &[HookDefinition],
    hook_type: &str,
    fired_hook_ids: &[String],
) -> bool {
    opted_in_definitions(hooks, hook_type)
        .iter()
        .any(|h| fired_hook_ids.iter().any(|id| id == &h.id))
}

/// Description of the first opted-in hook definition of `hook_type`.
pub fn hook_checkpoint_description(hooks: &[HookDefinition], hook_type: &str) -> Option<String> {
    opted_in_definitions(hooks, hook_type)
        .iter()
        .find_map(|h| h.checkpoint_description.clone())
}

/// Description of the first fired opted-in definition of `hook_type`.
pub fn hook_checkpoint_description_fired(
    hooks: &[HookDefinition],
    hook_type: &str,
    fired_hook_ids: &[String],
) -> Option<String> {
    opted_in_definitions(hooks, hook_type)
        .iter()
        .filter(|h| fired_hook_ids.iter().any(|id| id == &h.id))
        .find_map(|h| h.checkpoint_description.clone())
}

/// Publish the `HOOK_TRIGGERED` audit event for one fire.
///
/// The event is routable and matchable by trigger templates:
/// - `execution_id` / `agent_loop_id` come from the hook context;
/// - `workflow_id` is picked up from the context data when the caller
///   injected it (workflow hooks do; agent hooks have no workflow);
/// - metadata carries `hook_type` as a single-element list holding the fired
///   type (a trigger matches it with a plain string metadata condition; list
///   containment is part of the matcher), `event_category`
///   (observable / request / mutated, see `wf_types::hook::hook_effect`),
///   `hook_count`, per-hook `priorities` and `payloads` (template-resolved),
///   plus the fire summary: `handlers` (name / outcome / duration_ms /
///   error per notified handler) and the total `duration_ms`. `hook_count`
///   counts matched static definitions (condition-passed, with or without a
///   handler) while `handlers` lists only notified handlers, so the two
///   counts differ whenever definitions lack handlers or dynamic handlers
///   join the fire.
///
/// The aggregate outcome is `vetoed` when any notified handler vetoed,
/// `vetoed_observed` when a veto was recorded at a non-gate point, and
/// `continue` otherwise. A handler's `replace` decision is not an
/// aggregate outcome: it appears only in that handler's entry in the
/// summary, never in the top-level outcome.
///
/// Returns the number of events published (0 when nothing was fired or
/// no bus is attached). Empty fires of observable hooks are silently
/// skipped; empty fires of request / mutated hooks emit a warning so a
/// missing handler does not go unnoticed. Trigger-closed points (see
/// `wf_types::hook::hook_allows_trigger`) with no notified handler are also
/// skipped: without a sync handler their fire publishes no audit event
/// because no consumer may subscribe to it.
pub fn publish_hook_audit_event(
    event_bus: Option<&EventBus>,
    ctx: &HookContext,
    payloads: &[Value],
    priorities: &[i32],
    results: &[HandlerResult],
    duration_ms: i64,
) -> usize {
    if payloads.is_empty() && results.is_empty() {
        if wf_types::hook::hook_requires_handler(&ctx.hook_type) {
            tracing::warn!(
                hook_type = %ctx.hook_type,
                execution_id = %ctx.execution_id,
                "request/mutated hook fired with no matched definitions or handlers"
            );
        } else {
            tracing::debug!(
                hook_type = %ctx.hook_type,
                execution_id = %ctx.execution_id,
                "observable hook fired with no matched definitions or handlers; no audit event published"
            );
        }
        return 0;
    }
    if results.is_empty() && !wf_types::hook::hook_allows_trigger(&ctx.hook_type) {
        if wf_types::hook::hook_requires_handler(&ctx.hook_type) {
            tracing::warn!(
                hook_type = %ctx.hook_type,
                execution_id = %ctx.execution_id,
                "trigger-closed request hook fired with no notified handler; no audit event published"
            );
        } else {
            tracing::debug!(
                hook_type = %ctx.hook_type,
                execution_id = %ctx.execution_id,
                "trigger-closed hook fired with no notified handler; no audit event published"
            );
        }
        return 0;
    }
    let Some(bus) = event_bus else {
        return 0;
    };

    let handlers: Vec<Value> = results
        .iter()
        .map(|r| {
            let mut entry = serde_json::Map::new();
            entry.insert("name".to_string(), Value::String(r.name.clone()));
            if let Some(hook_id) = r.hook_id.as_deref() {
                entry.insert("hook_id".to_string(), Value::String(hook_id.to_string()));
            }
            entry.insert(
                "outcome".to_string(),
                Value::String(r.outcome.as_str().to_string()),
            );
            entry.insert(
                "duration_ms".to_string(),
                Value::Number(serde_json::Number::from(r.duration_ms)),
            );
            if let Some(error) = &r.error {
                entry.insert("error".to_string(), Value::String(error.clone()));
            }
            if let crate::hooks::types::HookOutcome::Veto { reason } = &r.outcome {
                entry.insert("veto_reason".to_string(), Value::String(reason.clone()));
            }
            Value::Object(entry)
        })
        .collect();

    let vetoed = results.iter().any(|r| r.outcome.is_veto());
    let gate = wf_types::hook::is_gate_hook(&ctx.hook_type);
    let blocked = vetoed && gate;
    let outcome = if blocked {
        "vetoed"
    } else if vetoed {
        "vetoed_observed"
    } else {
        "continue"
    };
    let metadata_value = serde_json::json!({
        "hook_type": [ctx.hook_type],
        "event_category": wf_types::hook::hook_effect(&ctx.hook_type).as_str(),
        "trigger_closed": !wf_types::hook::hook_allows_trigger(&ctx.hook_type),
        "hook_count": payloads.len(),
        "priorities": priorities,
        "payloads": payloads,
        "handlers": handlers,
        "outcome": outcome,
        "blocked": blocked,
        "handler_errors": results.iter().filter_map(|r| r.error.as_ref().map(|e| {
            serde_json::json!({"name": r.name, "error": e})
        })).collect::<Vec<_>>(),
        "duration_ms": duration_ms,
    });
    let metadata = metadata_value
        .as_object()
        .map(|obj| {
            obj.iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect::<HashMap<_, _>>()
        })
        .unwrap_or_default();
    let workflow_id = ctx
        .data
        .get("workflow_id")
        .and_then(|v| v.as_str())
        .map(|s| Id::from(s.to_string()));
    let event = BaseEvent {
        id: wf_types::Id::new(),
        r#type: EventType::HookTriggered,
        timestamp: wf_common::now(),
        event_name: None,
        workflow_id,
        execution_id: Some(ctx.execution_id.clone()),
        agent_loop_id: Some(ctx.execution_id.clone()),
        metadata: Some(metadata),
    };
    let _ = bus.publish(event);
    1
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::hooks::types::HookOutcome;
    use wf_types::Id;

    fn make_hook(id: &str, hook_type: &str, priority: i32, enabled: bool) -> HookDefinition {
        HookDefinition {
            id: id.to_string(),
            hook_type: hook_type.to_string(),
            priority,
            condition: None,
            enabled,
            payload: None,
            handler: None,
            create_checkpoint: None,
            checkpoint_description: None,
        }
    }

    #[test]
    fn test_filter_by_type() {
        let hooks = vec![
            make_hook("1", "before_iteration", 10, true),
            make_hook("2", "after_iteration", 5, true),
            make_hook("3", "before_iteration", 1, true),
        ];
        let filtered = filter_and_sort_hooks(&hooks, "before_iteration");
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].id, "1");
        assert_eq!(filtered[1].id, "3");
    }

    #[test]
    fn test_filter_disabled() {
        let hooks = vec![
            make_hook("1", "before_iteration", 10, false),
            make_hook("2", "before_iteration", 5, true),
        ];
        let filtered = filter_and_sort_hooks(&hooks, "before_iteration");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "2");
    }

    #[test]
    fn test_sort_by_priority_desc() {
        let hooks = vec![
            make_hook("1", "before_iteration", 1, true),
            make_hook("2", "before_iteration", 100, true),
            make_hook("3", "before_iteration", 50, true),
        ];
        let filtered = filter_and_sort_hooks(&hooks, "before_iteration");
        assert_eq!(filtered[0].id, "2");
        assert_eq!(filtered[1].id, "3");
        assert_eq!(filtered[2].id, "1");
    }

    #[test]
    fn test_evaluate_condition_none() {
        let ctx = HashMap::new();
        assert!(evaluate_hook_condition(None, &ctx).unwrap());
    }

    #[test]
    fn test_evaluate_condition_true() {
        let mut ctx = HashMap::new();
        ctx.insert("flag".to_string(), serde_json::Value::Bool(true));
        assert!(evaluate_hook_condition(Some("flag"), &ctx).unwrap());
    }

    #[test]
    fn test_evaluate_condition_false() {
        let ctx = HashMap::new();
        assert!(!evaluate_hook_condition(Some("missing"), &ctx).unwrap());
    }

    #[test]
    fn test_opt_in_honors_only_fired_definitions() {
        fn opt_in(id: &str) -> HookDefinition {
            HookDefinition {
                id: Id::from(id.to_string()),
                hook_type: "BEFORE_EXECUTE".to_string(),
                priority: 0,
                condition: None,
                enabled: true,
                payload: None,
                handler: None,
                create_checkpoint: Some(true),
                checkpoint_description: Some(format!("{id} snapshot")),
            }
        }
        let hooks = vec![opt_in("h-fired"), opt_in("h-filtered")];
        let fired = vec!["h-fired".to_string()];
        assert!(hook_opted_in_fired(&hooks, "BEFORE_EXECUTE", &fired));
        assert_eq!(
            hook_checkpoint_description_fired(&hooks, "BEFORE_EXECUTE", &fired),
            Some("h-fired snapshot".to_string())
        );
        assert!(!hook_opted_in_fired(&hooks, "BEFORE_EXECUTE", &[]));
        assert_eq!(
            hook_checkpoint_description_fired(&hooks, "BEFORE_EXECUTE", &[]),
            None
        );
        assert!(!hook_opted_in_fired(&hooks, "AFTER_EXECUTE", &fired));
    }

    fn hook_ctx(execution_id: &str, data: HashMap<String, Value>) -> HookContext {
        HookContext {
            execution_id: Id::from(execution_id.to_string()),
            hook_type: "test".to_string(),
            data,
            cancellation: tokio_util::sync::CancellationToken::new(),
            attachment: None,
        }
    }

    #[test]
    fn test_publish_without_bus_is_noop() {
        let ctx = hook_ctx("exec-1", HashMap::new());
        assert_eq!(publish_hook_audit_event(None, &ctx, &[], &[], &[], 0), 0);
    }

    #[test]
    fn test_publish_empty_dispatch_is_noop() {
        let bus = Arc::new(EventBus::new(16));
        let ctx = hook_ctx("exec-1", HashMap::new());
        assert_eq!(
            publish_hook_audit_event(Some(&bus), &ctx, &[], &[], &[], 0),
            0
        );
    }

    #[test]
    fn test_event_bus_receives_audit_event() {
        let bus = Arc::new(EventBus::new(16));
        let ctx = hook_ctx("exec-1", HashMap::new());

        let mut sub = bus.subscribe();

        let results = vec![HandlerResult {
            name: "r1".to_string(),
            hook_id: None,
            outcome: HookOutcome::Continue,
            duration_ms: 3,
            error: None,
        }];
        assert_eq!(
            publish_hook_audit_event(Some(&bus), &ctx, &[Value::Null], &[1], &results, 3),
            1
        );

        let event = sub.try_recv().unwrap();
        assert_eq!(event.r#type, EventType::HookTriggered);
        assert_eq!(event.execution_id.as_deref(), Some("exec-1"));
        assert_eq!(event.agent_loop_id.as_deref(), Some("exec-1"));
        let metadata = event.metadata.as_ref().unwrap();
        assert_eq!(metadata["hook_type"], serde_json::json!(["test"]));
        assert_eq!(metadata["hook_count"], serde_json::json!(1));
        assert_eq!(metadata["handlers"][0]["name"], serde_json::json!("r1"));
        assert_eq!(
            metadata["handlers"][0]["outcome"],
            serde_json::json!("continue")
        );
        assert_eq!(metadata["handlers"][0]["duration_ms"], serde_json::json!(3));
    }

    #[test]
    fn test_veto_outcome_serialized_on_audit_event() {
        let bus = Arc::new(EventBus::new(16));
        let gate_ctx = HookContext {
            execution_id: Id::from("exec-1".to_string()),
            hook_type: "BEFORE_EXECUTE".to_string(),
            data: HashMap::new(),
            cancellation: tokio_util::sync::CancellationToken::new(),
            attachment: None,
        };
        let mut sub = bus.subscribe();

        let results = vec![HandlerResult {
            name: "gate".to_string(),
            hook_id: None,
            outcome: HookOutcome::Veto {
                reason: "missing input file".to_string(),
            },
            duration_ms: 1,
            error: None,
        }];
        assert_eq!(
            publish_hook_audit_event(Some(&bus), &gate_ctx, &[Value::Null], &[1], &results, 1),
            1
        );

        let event = sub.try_recv().unwrap();
        let metadata = event.metadata.as_ref().unwrap();
        assert_eq!(metadata["outcome"], serde_json::json!("vetoed"));
        assert_eq!(metadata["blocked"], serde_json::json!(true));
        assert_eq!(
            metadata["handlers"][0]["outcome"],
            serde_json::json!("vetoed")
        );
        assert_eq!(
            metadata["handlers"][0]["veto_reason"],
            serde_json::json!("missing input file")
        );

        // Non-gate veto is observed, never blocking.
        let observed_ctx = hook_ctx("exec-1", HashMap::new());
        publish_hook_audit_event(Some(&bus), &observed_ctx, &[Value::Null], &[1], &results, 1);
        let event = sub.try_recv().unwrap();
        let metadata = event.metadata.as_ref().unwrap();
        assert_eq!(metadata["outcome"], serde_json::json!("vetoed_observed"));
        assert_eq!(metadata["blocked"], serde_json::json!(false));
    }

    #[test]
    fn test_event_picks_up_workflow_id_from_context_data() {
        let bus = Arc::new(EventBus::new(16));
        let mut data = HashMap::new();
        data.insert("workflow_id".to_string(), serde_json::json!("wf-1"));
        let ctx = hook_ctx("exec-1", data);

        let mut sub = bus.subscribe();

        publish_hook_audit_event(Some(&bus), &ctx, &[Value::Null], &[1], &[], 1);

        let event = sub.try_recv().unwrap();
        assert_eq!(event.workflow_id.as_deref(), Some("wf-1"));
    }

    #[test]
    fn test_handler_errors_aggregated_in_metadata() {
        let bus = Arc::new(EventBus::new(16));
        let ctx = hook_ctx("exec-1", HashMap::new());
        let mut sub = bus.subscribe();

        let results = vec![
            HandlerResult {
                name: "ok-handler".to_string(),
                hook_id: None,
                outcome: HookOutcome::Continue,
                duration_ms: 1,
                error: None,
            },
            HandlerResult {
                name: "missing-handler".to_string(),
                hook_id: Some("h-1".to_string()),
                outcome: HookOutcome::Continue,
                duration_ms: 0,
                error: Some("handler not registered".to_string()),
            },
        ];
        publish_hook_audit_event(Some(&bus), &ctx, &[Value::Null], &[1], &results, 1);

        let event = sub.try_recv().unwrap();
        let metadata = event.metadata.as_ref().unwrap();
        let errors = metadata["handler_errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0]["name"], serde_json::json!("missing-handler"));
        assert_eq!(
            errors[0]["error"],
            serde_json::json!("handler not registered")
        );
    }

    #[test]
    fn test_audit_event_carries_category() {
        let bus = Arc::new(EventBus::new(16));
        let ctx = hook_ctx("exec-1", HashMap::new());
        let mut sub = bus.subscribe();

        publish_hook_audit_event(Some(&bus), &ctx, &[Value::Null], &[1], &[], 1);

        let event = sub.try_recv().unwrap();
        let metadata = event.metadata.as_ref().unwrap();
        assert_eq!(metadata["event_category"], serde_json::json!("observable"));
    }
    #[test]
    fn test_empty_request_dispatch_still_returns_zero() {
        let bus = Arc::new(EventBus::new(16));
        let ctx = HookContext {
            execution_id: Id::from("exec-1".to_string()),
            hook_type: "CONTEXT_COMPRESSION_REQUESTED".to_string(),
            data: HashMap::new(),
            cancellation: tokio_util::sync::CancellationToken::new(),
            attachment: None,
        };
        assert_eq!(
            publish_hook_audit_event(Some(&bus), &ctx, &[], &[], &[], 0),
            0
        );
    }

    #[test]
    fn test_trigger_closed_without_handlers_skips_audit() {
        let bus = Arc::new(EventBus::new(16));
        let mut sub = bus.subscribe();
        let ctx = HookContext {
            execution_id: Id::from("exec-1".to_string()),
            hook_type: "BEFORE_EXECUTE".to_string(),
            data: HashMap::new(),
            cancellation: tokio_util::sync::CancellationToken::new(),
            attachment: None,
        };
        assert_eq!(
            publish_hook_audit_event(Some(&bus), &ctx, &[Value::Null], &[1], &[], 1),
            0
        );
        assert!(sub.try_recv().is_err());
    }

    #[test]
    fn test_handler_hook_id_surfaced_on_audit_event() {
        let bus = Arc::new(EventBus::new(16));
        let ctx = hook_ctx("exec-1", HashMap::new());
        let mut sub = bus.subscribe();
        let results = vec![HandlerResult {
            name: "named".to_string(),
            hook_id: Some("h-9".to_string()),
            outcome: HookOutcome::Continue,
            duration_ms: 1,
            error: None,
        }];
        assert_eq!(
            publish_hook_audit_event(Some(&bus), &ctx, &[Value::Null], &[1], &results, 1),
            1
        );
        let event = sub.try_recv().unwrap();
        let metadata = event.metadata.as_ref().unwrap();
        assert_eq!(metadata["handlers"][0]["hook_id"], serde_json::json!("h-9"));
    }
}
