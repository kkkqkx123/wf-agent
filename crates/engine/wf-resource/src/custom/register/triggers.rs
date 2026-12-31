use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use wf_core::registry::{ConcurrentRegistry, Registry};
use wf_types::trigger::{TriggerCondition, TriggerTemplate};

use crate::custom::types::{CustomTriggerCondition, CustomTriggerDefinition};
use crate::registry::{register_item_skip, register_item_strict};
use crate::result::Summary;

fn now_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn register_custom_triggers(
    registry: &ConcurrentRegistry<TriggerTemplate>,
    triggers: Vec<CustomTriggerDefinition>,
    skip_if_exists: bool,
) -> Summary {
    let mut total = Summary::new();
    let ts = now_ts();

    // Phase one: build every candidate and run the single-template
    // validation, so malformed definitions fail individually first.
    let mut candidates: Vec<TriggerTemplate> = Vec::new();
    for t in triggers {
        // No action = the template can match forever but never do anything:
        // rejected explicitly instead of registered as a silent no-op.
        if t.action.is_none() {
            total.merge(Summary::err(
                &t.name,
                "custom trigger has no action; nothing would execute on match".to_string(),
            ));
            continue;
        }
        let (condition, producer, producer_enabled) = match &t.condition {
            // Custom event triggers match `NODE_CUSTOM_EVENT` events by their
            // concrete `event_name`.
            CustomTriggerCondition::Event { value } => (
                TriggerCondition {
                    event_type: "NODE_CUSTOM_EVENT".into(),
                    event_name: Some(value.clone()),
                    condition: None,
                    metadata: None,
                    metadata_exists: None,
                    execution_prefix: None,
                },
                None,
                None,
            ),
            // Schedules are fed by the runtime scheduler: the typed
            // producer carries the validated spec on the template itself;
            // the condition reuses the event competition scope keys through
            // `translate_schedule_to_condition`.
            CustomTriggerCondition::Schedule {
                cron,
                tz,
                target,
                misfire,
                enabled,
            } => {
                let producer =
                    wf_types::trigger::TriggerProducer::Schedule(wf_types::trigger::ScheduleSpec {
                        cron: cron.clone(),
                        tz: tz.clone(),
                        target: target.clone(),
                        misfire: *misfire,
                        enabled: *enabled,
                    });
                if let Err(e) = producer.validate_for_registration(&t.name, t.action.as_ref()) {
                    total.merge(Summary::err(&t.name, e));
                    continue;
                }
                let condition = producer.condition(&t.name);
                (condition, Some(producer), Some(*enabled))
            }
            // Webhooks are fed by the server ingress gateway at
            // `POST /api/v1/webhooks/{name}`; the typed producer carries
            // auth, input mapping and target on the template itself.
            CustomTriggerCondition::Webhook {
                auth,
                input_mapping,
                target,
            } => {
                let producer =
                    wf_types::trigger::TriggerProducer::Webhook(wf_types::trigger::WebhookSpec {
                        auth: auth.clone(),
                        input_mapping: input_mapping.clone(),
                        target: target.clone(),
                    });
                if let Err(e) = producer.validate_for_registration(&t.name, t.action.as_ref()) {
                    total.merge(Summary::err(&t.name, e));
                    continue;
                }
                let condition = producer.condition(&t.name);
                (condition, Some(producer), None)
            }
        };

        // Template-level metadata has no consumer: matching reads the
        // condition's metadata, not the template's. Accepting it silently
        // would drop configuration, so a non-empty value is a definition
        // error here.
        let metadata_nonempty = t.metadata.as_ref().is_some_and(|m| {
            !m.is_null() && !matches!(m, serde_json::Value::Object(obj) if obj.is_empty())
        });
        if metadata_nonempty {
            total.merge(Summary::err(
                &t.name,
                "custom trigger metadata is not supported on templates; move matching values into condition.metadata".to_string(),
            ));
            continue;
        }

        let template = TriggerTemplate {
            producer,
            source_id: None,
            source_version: None,
            name: t.name.clone(),
            description: Some(t.description.clone()),
            condition: Some(condition),
            action: t.action,
            enabled: Some(producer_enabled.unwrap_or(true)),
            max_triggers: None,
            priority: t.priority,
            dispatch_mode: t.dispatch_mode,
            created_at: ts,
            updated_at: ts,
        };

        if let Err(e) = wf_config::processor::trigger::validate_trigger_template(&template) {
            total.merge(Summary::err(&t.name, e.to_string()));
            continue;
        }
        candidates.push(template);
    }

    // Phase two: check the competition scopes of the merged set (already
    // registered templates plus this batch). Incoming members of a violated
    // scope are rejected with the scope message; the rest registers.
    // Violated scopes with no incoming member are pre-existing conflicts and
    // only warn here.
    let existing: Vec<TriggerTemplate> = registry
        .list()
        .iter()
        .filter_map(|key| registry.get(key).map(|t| t.as_ref().clone()))
        .collect();
    // Unified registration entry: single-template shape (already applied
    // per candidate above, re-checked idempotently) plus the merged-set
    // scope check.
    let (validated, reports) =
        wf_config::processor::trigger::validate_trigger_registration(&existing, &candidates);
    let candidates = validated.unwrap_or_default();
    let mut rejected: HashMap<String, String> = HashMap::new();
    for report in reports {
        if report.incoming_names.is_empty() {
            tracing::warn!(
                "pre-existing trigger scope violation without incoming subscriber: {}",
                report.message,
            );
            continue;
        }
        for name in report.incoming_names {
            rejected
                .entry(name)
                .or_insert_with(|| report.message.clone());
        }
    }
    for template in candidates {
        if let Some(message) = rejected.remove(&template.name) {
            total.merge(Summary::err(&template.name, message));
            continue;
        }
        total.merge(if skip_if_exists {
            register_item_skip(registry, template.name.clone(), template)
        } else {
            register_item_strict(registry, template.name.clone(), template)
        });
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom::types::CustomTriggerCondition;
    use crate::registry::ResourceRegistries;

    fn event_trigger(name: &str) -> CustomTriggerDefinition {
        CustomTriggerDefinition {
            name: name.to_string(),
            description: "t".to_string(),
            condition: CustomTriggerCondition::Event {
                value: "on_issue_created".to_string(),
            },
            action: Some(wf_types::trigger::TriggerAction::SetVariable {
                variable_name: "x".to_string(),
                value: serde_json::json!(1),
            }),
            priority: None,
            dispatch_mode: None,
            config: None,
            metadata: None,
        }
    }

    #[test]
    fn event_trigger_registers_with_real_event_type_and_action() {
        let regs = ResourceRegistries::new();
        let summary = register_custom_triggers(
            &regs.trigger_templates,
            vec![event_trigger("on-issue")],
            false,
        );
        assert!(summary.failed.is_empty(), "{:?}", summary.failed);
        let template = regs
            .trigger_templates
            .get("on-issue")
            .expect("trigger registered");
        let condition = template.condition.as_ref().unwrap();
        assert_eq!(condition.event_type, "NODE_CUSTOM_EVENT");
        assert_eq!(condition.event_name.as_deref(), Some("on_issue_created"));
        assert!(template.action.is_some());
    }

    #[test]
    fn trigger_without_action_is_rejected() {
        let regs = ResourceRegistries::new();
        let mut trigger = event_trigger("noop-trigger");
        trigger.action = None;
        let summary = register_custom_triggers(&regs.trigger_templates, vec![trigger], false);
        assert!(summary.failed.iter().any(|f| f.id == "noop-trigger"));
        assert!(!regs.trigger_templates.has("noop-trigger"));
    }

    #[test]
    fn trigger_priority_and_dispatch_mode_pass_through() {
        let regs = ResourceRegistries::new();
        let mut trigger = event_trigger("ranked-trigger");
        trigger.priority = Some(5);
        trigger.dispatch_mode = Some(wf_types::trigger::TriggerDispatchMode::BestWin);
        let summary = register_custom_triggers(&regs.trigger_templates, vec![trigger], false);
        assert!(summary.failed.is_empty(), "{:?}", summary.failed);
        let template = regs
            .trigger_templates
            .get("ranked-trigger")
            .expect("trigger registered");
        assert_eq!(template.priority, Some(5));
        assert_eq!(
            template.dispatch_mode,
            Some(wf_types::trigger::TriggerDispatchMode::BestWin)
        );
    }

    #[test]
    fn second_subscriber_of_unique_scope_is_rejected() {
        let regs = ResourceRegistries::new();
        let summary = register_custom_triggers(
            &regs.trigger_templates,
            vec![event_trigger("first-trigger")],
            false,
        );
        assert!(summary.failed.is_empty(), "{:?}", summary.failed);
        let summary = register_custom_triggers(
            &regs.trigger_templates,
            vec![event_trigger("second-trigger")],
            false,
        );
        assert!(summary.failed.iter().any(|f| f.id == "second-trigger"));
        assert!(!regs.trigger_templates.has("second-trigger"));
        assert!(regs.trigger_templates.has("first-trigger"));
    }

    #[test]
    fn schedule_and_webhook_triggers_register_with_specs() {
        let regs = ResourceRegistries::new();
        let schedule = CustomTriggerDefinition {
            condition: CustomTriggerCondition::Schedule {
                cron: "0 2 * * *".to_string(),
                tz: Some("UTC".to_string()),
                target: wf_types::trigger::TriggerTarget::Create {
                    workflow_id: Some("nightly_flow".to_string()),
                    agent_id: None,
                    input: None,
                },
                misfire: wf_types::trigger::ScheduleMisfirePolicy::FireOnce,
                enabled: true,
            },
            action: Some(wf_types::trigger::TriggerAction::ExecuteWorkflow {
                workflow_id: "nightly_flow".to_string(),
                input: None,
                timeout: None,
            }),
            ..event_trigger("cron-trigger")
        };
        let webhook = CustomTriggerDefinition {
            condition: CustomTriggerCondition::Webhook {
                auth: wf_types::trigger::WebhookAuth::None,
                input_mapping: None,
                target: wf_types::trigger::TriggerTarget::Create {
                    workflow_id: None,
                    agent_id: Some("child".to_string()),
                    input: None,
                },
            },
            action: Some(wf_types::trigger::TriggerAction::ExecuteAgent {
                agent_id: "child".to_string(),
                prompt: None,
                model: None,
                input: None,
                timeout: None,
                checkpoint_message_interval: None,
            }),
            ..event_trigger("hook-trigger")
        };
        let summary =
            register_custom_triggers(&regs.trigger_templates, vec![schedule, webhook], false);
        assert!(summary.failed.is_empty(), "{:?}", summary.failed);
        let cron_template = regs
            .trigger_templates
            .get("cron-trigger")
            .expect("schedule registered");
        let condition = cron_template.condition.as_ref().unwrap();
        assert_eq!(condition.event_type, "NODE_CUSTOM_EVENT");
        assert_eq!(condition.event_name.as_deref(), Some("cron-trigger"));
        let Some(wf_types::trigger::TriggerProducer::Schedule(spec)) = &cron_template.producer
        else {
            panic!("schedule producer stored on template");
        };
        assert_eq!(spec.cron, "0 2 * * *");
        let hook_template = regs
            .trigger_templates
            .get("hook-trigger")
            .expect("webhook registered");
        assert!(
            matches!(
                &hook_template.producer,
                Some(wf_types::trigger::TriggerProducer::Webhook(_))
            ),
            "webhook producer stored on template"
        );
    }

    #[test]
    fn invalid_schedule_and_webhook_are_rejected() {
        let regs = ResourceRegistries::new();
        let bad_cron = CustomTriggerDefinition {
            condition: CustomTriggerCondition::Schedule {
                cron: "not a cron".to_string(),
                tz: None,
                target: wf_types::trigger::TriggerTarget::ExecutionScoped,
                misfire: wf_types::trigger::ScheduleMisfirePolicy::Skip,
                enabled: true,
            },
            ..event_trigger("bad-cron")
        };
        let bad_tz = CustomTriggerDefinition {
            condition: CustomTriggerCondition::Schedule {
                cron: "0 2 * * *".to_string(),
                tz: Some("Asia/Shanghai".to_string()),
                target: wf_types::trigger::TriggerTarget::ExecutionScoped,
                misfire: wf_types::trigger::ScheduleMisfirePolicy::Skip,
                enabled: true,
            },
            ..event_trigger("bad-tz")
        };
        let bad_auth = CustomTriggerDefinition {
            condition: CustomTriggerCondition::Webhook {
                auth: wf_types::trigger::WebhookAuth::Token {
                    token: String::new(),
                },
                input_mapping: None,
                target: wf_types::trigger::TriggerTarget::ExecutionScoped,
            },
            ..event_trigger("bad-auth")
        };
        // Execution-scoped schedules have no binding surface yet and are
        // rejected instead of registering a template that can never fire.
        let scoped_schedule = CustomTriggerDefinition {
            condition: CustomTriggerCondition::Schedule {
                cron: "0 2 * * *".to_string(),
                tz: None,
                target: wf_types::trigger::TriggerTarget::ExecutionScoped,
                misfire: wf_types::trigger::ScheduleMisfirePolicy::Skip,
                enabled: true,
            },
            ..event_trigger("scoped-schedule")
        };
        // Creation target with an execution-scoped action never fires.
        let mismatched = CustomTriggerDefinition {
            condition: CustomTriggerCondition::Schedule {
                cron: "0 2 * * *".to_string(),
                tz: None,
                target: wf_types::trigger::TriggerTarget::Create {
                    workflow_id: Some("w".to_string()),
                    agent_id: None,
                    input: None,
                },
                misfire: wf_types::trigger::ScheduleMisfirePolicy::Skip,
                enabled: true,
            },
            ..event_trigger("mismatched")
        };
        let summary = register_custom_triggers(
            &regs.trigger_templates,
            vec![bad_cron, bad_tz, bad_auth, scoped_schedule, mismatched],
            false,
        );
        for id in [
            "bad-cron",
            "bad-tz",
            "bad-auth",
            "scoped-schedule",
            "mismatched",
        ] {
            assert!(
                summary.failed.iter().any(|f| f.id == id),
                "{:?}",
                summary.failed
            );
            assert!(!regs.trigger_templates.has(id));
        }
    }

    #[test]
    fn scoped_webhooks_mount_by_template_name_without_path_state() {
        // Webhook mounts are keyed by template name, so two scoped
        // webhooks coexist without any path bookkeeping.
        let regs = ResourceRegistries::new();
        let first = CustomTriggerDefinition {
            condition: CustomTriggerCondition::Webhook {
                auth: wf_types::trigger::WebhookAuth::None,
                input_mapping: None,
                target: wf_types::trigger::TriggerTarget::ExecutionScoped,
            },
            ..event_trigger("first-hook")
        };
        let summary = register_custom_triggers(&regs.trigger_templates, vec![first], false);
        assert!(summary.failed.is_empty(), "{:?}", summary.failed);
        let second = CustomTriggerDefinition {
            condition: CustomTriggerCondition::Webhook {
                auth: wf_types::trigger::WebhookAuth::None,
                input_mapping: None,
                target: wf_types::trigger::TriggerTarget::ExecutionScoped,
            },
            ..event_trigger("second-hook")
        };
        let summary = register_custom_triggers(&regs.trigger_templates, vec![second], false);
        assert!(summary.failed.is_empty(), "{:?}", summary.failed);
        assert!(regs.trigger_templates.has("first-hook"));
        assert!(regs.trigger_templates.has("second-hook"));
    }
}
