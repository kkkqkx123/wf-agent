use serde::{Deserialize, Serialize};

/// Persisted trigger template definition. A trigger template is a reusable
/// trigger definition that agent loops reference by name.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TriggerTemplateStorageMetadata {
    pub id: super::super::Id,
    pub name: String,
    pub description: Option<String>,
    /// Business version label of the template, when it carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub category: Option<String>,
    pub tags: Option<Vec<String>>,
    pub enabled: bool,
    pub max_triggers: Option<u32>,
    pub priority: Option<i32>,
    /// Per-event dispatch mode declared for the scope this template
    /// subscribes to. Absent means the default unique dispatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_mode: Option<crate::trigger::TriggerDispatchMode>,
    /// Serialized trigger condition (event name / condition expression).
    /// For producer-driven templates this is the derived producer
    /// condition, recomputed from `producer` at save time.
    pub condition: Option<serde_json::Value>,
    /// Serialized trigger action config.
    pub action_config: Option<serde_json::Value>,
    /// External producer feeding this template (cron schedule or webhook
    /// ingress). Absent means an ordinary event subscription.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub producer: Option<crate::trigger::TriggerProducer>,
    /// First-class derivation lineage: set when created from a template or
    /// cloned. Absent means sourceless; never backfilled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_from: Option<super::super::workflow::definition::DefinitionDerivation>,
    /// Optimistic-lock revision assigned by the formal save: one for a new
    /// row, incremented on every subsequent save. Zero is the unsaved
    /// state and stays off the wire.
    #[serde(default, skip_serializing_if = "crate::version::revision_is_zero")]
    pub revision: u64,
    pub created_at: super::super::Timestamp,
    pub updated_at: super::super::Timestamp,
}

impl TriggerTemplateStorageMetadata {
    /// Derived listing classification, computed from the producer and the
    /// condition shape rather than stored: `schedule` / `webhook` for
    /// producer-driven templates, `event` when the condition carries an
    /// event type, `condition` for a pure expression condition, and
    /// `conditionless` when no condition is attached (such a template
    /// never matches; the name must not be read as "fires on a schedule").
    pub fn classification(&self) -> &'static str {
        match &self.producer {
            Some(crate::trigger::TriggerProducer::Schedule(_)) => "schedule",
            Some(crate::trigger::TriggerProducer::Webhook(_)) => "webhook",
            None => match &self.condition {
                None => "conditionless",
                Some(condition) => {
                    let event_type = condition
                        .get("event_type")
                        .or_else(|| condition.get("eventType"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if event_type.is_empty() {
                        "condition"
                    } else {
                        "event"
                    }
                }
            },
        }
    }
}
