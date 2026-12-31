use std::collections::HashMap;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use wf_types::events::{BaseEvent, EventType};
use wf_types::trigger::{
    hook_type_dimension, TriggerAction, TriggerCondition, TriggerDispatchMode, TriggerTemplate,
};

use crate::model::{TriggerEventView, TriggerTemplateView};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TriggerDryRun {
    pub event_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_name: Option<String>,
    pub candidates: Vec<String>,
    pub dropped: Vec<TriggerDrop>,
    pub winners: Vec<TriggerWinnerView>,
    /// Governor budget state is runtime state, not snapshot data, so a dry
    /// run never claims a permit: this note states that once, in place of
    /// a fabricated per-template verdict.
    pub governor_budget: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TriggerDrop {
    pub template_name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TriggerWinnerView {
    pub template_name: String,
    /// Dispatch key the listener would stamp for this (event, template):
    /// the shared in-flight guard and budget key.
    pub dispatch_key: String,
    /// Competition scope the winner came from, rendered from its scope key.
    pub scope: String,
}

pub fn is_compression_target(event_type: &str) -> bool {
    event_type == "CONTEXT_COMPRESSION_REQUESTED"
}

/// Synthetic execution id stamped on dry-run events so in-execution
/// actions are eligible exactly as the listener would treat a real
/// emitting execution. Execution-prefix filters evaluate against it.
const DRY_RUN_EXECUTION_ID: &str = "dry-run";

/// Convert one snapshot template view into the engine's template type so
/// the dry run executes the listener's own matcher and arbiter instead of
/// a local re-implementation. The placeholder action only satisfies the
/// matcher's shape checks (presence, execution-creating classification,
/// reserved compression action for the builtin view); a dry run never
/// executes actions.
fn to_engine_template(view: &TriggerTemplateView) -> TriggerTemplate {
    let action = if view.builtin {
        TriggerAction::ExecuteContextCompression {}
    } else if view.creating {
        TriggerAction::ExecuteWorkflow {
            workflow_id: "dry-run".to_string(),
            input: None,
            timeout: None,
        }
    } else {
        TriggerAction::StopWorkflowExecution {}
    };
    TriggerTemplate {
        name: view.name.clone(),
        source_id: None,
        source_version: None,
        description: None,
        condition: Some(TriggerCondition {
            event_type: view.event_type.clone(),
            event_name: view.event_name.clone(),
            condition: view.expression.clone(),
            metadata: view.metadata.clone(),
            metadata_exists: view.metadata_exists.clone(),
            execution_prefix: view.execution_prefix.clone(),
        }),
        action: Some(action),
        producer: None,
        enabled: Some(view.enabled),
        max_triggers: view.max_triggers,
        priority: view.priority,
        dispatch_mode: match view.dispatch_mode.as_deref() {
            Some("best_win") => Some(TriggerDispatchMode::BestWin),
            Some("unique") => Some(TriggerDispatchMode::Unique),
            _ => None,
        },
        created_at: 0,
        updated_at: 0,
    }
}

/// Human-readable scope label for one winner, from its scope key.
fn scope_label(template: &TriggerTemplate) -> String {
    let condition = template
        .condition
        .as_ref()
        .expect("winner template has a condition");
    let mut label = condition.event_type.clone();
    if let Some(name) = &condition.event_name {
        label.push_str(&format!(" name='{name}'"));
    }
    if let Some(hook) = hook_type_dimension(condition) {
        label.push_str(&format!(" hook='{hook}'"));
    }
    label
}

/// Explain why one non-candidate view did not reach the candidate list.
/// The decisive checks mirror the listener guards in the same order the
/// engine applies them; anything subtler (metadata pins, expression,
/// prefix) is reported as a plain non-match rather than guessed.
fn drop_reason(view: &TriggerTemplateView, engine: &TriggerTemplate, event_type: &str) -> String {
    if !view.enabled {
        return "disabled".to_string();
    }
    if view.event_type != event_type {
        return format!(
            "event type mismatch: want {}, got {}",
            view.event_type, event_type
        );
    }
    let condition = engine
        .condition
        .as_ref()
        .expect("converted template has a condition");
    if condition.targets_compression_signal() && !view.builtin {
        return "guarded: compression signal needs a hook handler".to_string();
    }
    if condition.targets_before_hook() {
        return "guarded: BEFORE hook point needs a veto handler".to_string();
    }
    "did not match (metadata, expression, execution-prefix or action rules)".to_string()
}

/// Dry-run one event through the engine's real candidate matching and
/// scope arbitration. `variables` are merged into the event metadata so
/// expression conditions evaluate against the same names they would see
/// on a live event.
pub fn dry_run(
    templates: &[TriggerTemplateView],
    event_type: &str,
    event_name: Option<&str>,
    variables: &HashMap<String, serde_json::Value>,
) -> TriggerDryRun {
    let governor_budget =
        "not evaluated: governor budget and in-flight state are runtime state, not snapshot data"
            .to_string();
    let Ok(parsed_type) = EventType::from_str(event_type) else {
        return TriggerDryRun {
            event_type: event_type.to_string(),
            event_name: event_name.map(str::to_string),
            candidates: Vec::new(),
            dropped: templates
                .iter()
                .map(|view| TriggerDrop {
                    template_name: view.name.clone(),
                    reason: format!("unknown event type '{event_type}'"),
                })
                .collect(),
            winners: Vec::new(),
            governor_budget,
        };
    };
    let event = BaseEvent {
        id: wf_types::Id::new(),
        r#type: parsed_type,
        timestamp: 0,
        workflow_id: None,
        execution_id: Some(DRY_RUN_EXECUTION_ID.to_string()),
        agent_loop_id: None,
        event_name: event_name.map(str::to_string),
        metadata: if variables.is_empty() {
            None
        } else {
            Some(variables.clone())
        },
    };
    let engines: Vec<TriggerTemplate> = templates.iter().map(to_engine_template).collect();
    let candidates = wf_workflow::trigger::matcher::candidates(&engines, &event);
    let candidate_names: std::collections::HashSet<&str> =
        candidates.iter().map(|t| t.name.as_str()).collect();
    let dropped: Vec<TriggerDrop> = templates
        .iter()
        .zip(engines.iter())
        .filter(|(view, _)| !candidate_names.contains(view.name.as_str()))
        .map(|(view, engine)| TriggerDrop {
            template_name: view.name.clone(),
            reason: drop_reason(view, engine, event_type),
        })
        .collect();
    let winners = wf_workflow::trigger::arbiter::arbitrate(
        &candidates,
        &event,
        &wf_types::trigger::TriggerRuntimeLimits::default(),
    );
    TriggerDryRun {
        event_type: event_type.to_string(),
        event_name: event_name.map(str::to_string),
        candidates: candidates.iter().map(|t| t.name.clone()).collect(),
        dropped,
        winners: winners
            .iter()
            .map(|template| TriggerWinnerView {
                template_name: template.name.clone(),
                dispatch_key: wf_workflow::trigger::matcher::match_key(&event, &template.name),
                scope: scope_label(template),
            })
            .collect(),
        governor_budget,
    }
}

pub fn summarize_seen(events: &[TriggerEventView]) -> (usize, Vec<TriggerDrop>) {
    let matched = events.iter().filter(|e| e.matched).count();
    let drops = events
        .iter()
        .filter(|e| !e.matched)
        .map(|e| TriggerDrop {
            template_name: e.template_name.clone(),
            reason: e
                .drop_reason
                .clone()
                .unwrap_or_else(|| "unmatched".to_string()),
        })
        .collect();
    (matched, drops)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(name: &str, event_type: &str) -> TriggerTemplateView {
        TriggerTemplateView {
            name: name.to_string(),
            enabled: true,
            event_type: event_type.to_string(),
            event_name: None,
            expression: None,
            priority: None,
            scope: None,
            max_triggers: None,
            builtin: false,
            metadata: None,
            metadata_exists: None,
            execution_prefix: None,
            dispatch_mode: None,
            creating: false,
        }
    }

    #[test]
    fn disabled_template_is_dropped() {
        let mut template = view("t1", "NODE_COMPLETED");
        template.enabled = false;
        let run = dry_run(&[template], "NODE_COMPLETED", None, &Default::default());
        assert!(run.candidates.is_empty());
        assert!(run.winners.is_empty());
        assert_eq!(run.dropped.len(), 1);
        assert_eq!(run.dropped[0].reason, "disabled");
    }

    #[test]
    fn compression_signal_drops_user_but_keeps_builtin() {
        let user = view("user-compression", "CONTEXT_COMPRESSION_REQUESTED");
        let builtin = TriggerTemplateView {
            name: "builtin-context-compression".to_string(),
            builtin: true,
            ..user.clone()
        };
        let run = dry_run(
            &[user, builtin.clone()],
            "CONTEXT_COMPRESSION_REQUESTED",
            None,
            &Default::default(),
        );
        assert_eq!(run.candidates, vec!["builtin-context-compression"]);
        assert_eq!(run.dropped.len(), 1);
        assert_eq!(run.dropped[0].template_name, "user-compression");
        // The builtin wins its scope; the dry run claims no governor budget.
        assert_eq!(run.winners.len(), 1);
        assert_eq!(run.winners[0].template_name, "builtin-context-compression");
        assert!(run.governor_budget.contains("not evaluated"));
    }

    #[test]
    fn before_hook_subscription_is_dropped_by_the_engine_guard() {
        let mut template = view("before-observer", "HOOK_TRIGGERED");
        template.metadata = Some(HashMap::from([(
            "hook_type".to_string(),
            serde_json::json!("BEFORE_TOOL_CALL"),
        )]));
        let run = dry_run(&[template], "HOOK_TRIGGERED", None, &Default::default());
        assert!(
            run.candidates.is_empty(),
            "BEFORE subscriptions must not candidate"
        );
        assert_eq!(run.dropped.len(), 1);
        assert!(run.dropped[0].reason.contains("BEFORE"));
    }

    #[test]
    fn metadata_pins_decide_candidates() {
        let mut template = view("status-watcher", "NODE_COMPLETED");
        template.metadata = Some(HashMap::from([(
            "status".to_string(),
            serde_json::json!("completed"),
        )]));
        let mut variables = HashMap::new();
        variables.insert("status".to_string(), serde_json::json!("failed"));
        let run = dry_run(&[template.clone()], "NODE_COMPLETED", None, &variables);
        assert!(run.candidates.is_empty());
        variables.insert("status".to_string(), serde_json::json!("completed"));
        let run = dry_run(&[template], "NODE_COMPLETED", None, &variables);
        assert_eq!(run.candidates, vec!["status-watcher"]);
        assert_eq!(run.winners.len(), 1);
        assert_eq!(run.winners[0].dispatch_key, "dry-run:status-watcher");
    }
}
