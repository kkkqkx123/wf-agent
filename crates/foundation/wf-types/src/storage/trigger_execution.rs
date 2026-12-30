use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::str::FromStr;

/// Terminal outcome of one trigger action run, recorded in the durable
/// ledger. `Abandoned` distinguishes a run that never executed (the
/// listener shut down while it was queued or in flight) from a run that
/// executed and failed.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TriggerExecutionOutcome {
    Completed,
    Failed,
    Abandoned,
}

impl TriggerExecutionOutcome {
    /// Canonical wire representation (matches the serde `snake_case` rename).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Abandoned => "abandoned",
        }
    }
}

/// Raised when an outcome string does not match any known wire form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownTriggerExecutionOutcome(pub String);

impl std::fmt::Display for UnknownTriggerExecutionOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unknown trigger execution outcome: {}", self.0)
    }
}

impl std::error::Error for UnknownTriggerExecutionOutcome {}

/// Producer that fed one trigger fire, as stamped on the triggering
/// event metadata by the runtime scheduler / webhook gateway. Engine
/// events (including hook audit fires) carry no producer stamp and read
/// as `Event`; the builtin compression route reports through the
/// ledger as `Engine`. This replaces the former free-text ledger
/// `trigger_type`, which every writer filled differently.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TriggerProducerSource {
    Event,
    Schedule,
    Webhook,
    Engine,
}

impl TriggerProducerSource {
    /// Canonical wire representation (matches the serde `snake_case` rename).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Event => "event",
            Self::Schedule => "schedule",
            Self::Webhook => "webhook",
            Self::Engine => "engine",
        }
    }
}

impl std::fmt::Display for TriggerProducerSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl FromStr for TriggerProducerSource {
    type Err = UnknownTriggerExecutionOutcome;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "event" => Ok(Self::Event),
            "schedule" => Ok(Self::Schedule),
            "webhook" => Ok(Self::Webhook),
            "engine" => Ok(Self::Engine),
            other => Err(UnknownTriggerExecutionOutcome(other.to_string())),
        }
    }
}

impl FromStr for TriggerExecutionOutcome {
    type Err = UnknownTriggerExecutionOutcome;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "abandoned" => Ok(Self::Abandoned),
            other => Err(UnknownTriggerExecutionOutcome(other.to_string())),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TriggerExecutionStorageMetadata {
    pub id: super::super::Id,
    pub trigger_name: String,
    /// Stored definition the firing template was built from, when it has
    /// one, with its business version — so each ledger row identifies
    /// the exact template content that fired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_id: Option<super::super::Id>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_version: Option<String>,
    /// Producer that fed this fire, from the event metadata stamp;
    /// absent (legacy rows) reads as an event-bus fire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub producer_source: Option<TriggerProducerSource>,
    /// Producer fire identity (`<template>:<tick>` / caller `fire_id`)
    /// shared with the governor budget key for execution-less fires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire_id: Option<String>,
    pub event: String,
    /// Execution that emitted the triggering event (or the parent
    /// execution for nested actions); absent for cold-start fires.
    pub execution_id: Option<super::super::Id>,
    /// Agent loop that emitted the triggering event, when the emitter
    /// was an agent loop rather than a workflow run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_loop_id: Option<super::super::Id>,
    /// Execution this fire created (cold-start workflow/agent runs and
    /// nested child executions), when the action spawned one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_execution_id: Option<super::super::Id>,
    pub workflow_id: Option<super::super::Id>,
    pub outcome: TriggerExecutionOutcome,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub action_type: Option<String>,
    pub execution_time_ms: i64,
    pub triggered_at: super::super::Timestamp,
}
