use serde::{Deserialize, Serialize};

use crate::Id;

use super::TemporaryMode;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HookConfig {
    pub hook_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    pub enabled: bool,
    #[serde(default)]
    pub priority: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handler: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create_checkpoint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_description: Option<String>,
}

impl HookConfig {
    pub fn to_canonical(&self) -> crate::hook::CanonicalHookSpec {
        let mut spec = crate::hook::CanonicalHookSpec::from_parts(
            self.hook_type.clone(),
            self.condition.clone(),
            self.enabled,
            self.priority,
            self.payload.clone(),
            self.handler.clone(),
        );
        spec.create_checkpoint = self.create_checkpoint;
        spec.checkpoint_description = self.checkpoint_description.clone();
        spec
    }

    pub fn from_canonical(spec: &crate::hook::CanonicalHookSpec) -> Self {
        Self {
            hook_type: spec.hook_type.clone(),
            condition: spec.condition.clone(),
            enabled: spec.enabled,
            priority: spec.priority,
            payload: spec.payload.clone(),
            handler: spec.handler.clone(),
            create_checkpoint: spec.create_checkpoint,
            checkpoint_description: spec.checkpoint_description.clone(),
        }
    }

    pub fn from_agent_hook(hook: &crate::agent::AgentHookConfig) -> Self {
        Self::from_canonical(&crate::hook::CanonicalHookSpec::from_agent(hook))
    }
}

impl From<&crate::agent::AgentHookConfig> for HookConfig {
    fn from(hook: &crate::agent::AgentHookConfig) -> Self {
        Self::from_agent_hook(hook)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentLoopConfig {
    pub agent_id: Id,
    /// Business version of the agent definition this loop is pinned to,
    /// when the run was started against a snapshot. Frozen into the
    /// entity at loop entry like the model, and persisted with the
    /// config so records and checkpoints can report it. Absent means
    /// the loop follows the live definition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition_version: Option<String>,
    /// LLM profile id serving this loop. The field name is the historic
    /// transport spelling; the value is always a profile id, never a
    /// provider model name.
    pub model: String,
    /// Per-run generation override (sampling and thinking). When present
    /// it wins over the profile-level generation for every LLM call of
    /// this loop; the gateway merges it over the profile values. Frozen
    /// at loop entry like the model, and persisted with the config so a
    /// resumed loop keeps the same override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<crate::llm::generation::LlmGenerationParams>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_scope: Option<crate::config::file_scope::ExecutionFileScope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_iterations: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_execution_time: Option<u64>,
    #[serde(default)]
    pub hooks: Vec<HookConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available_tool_names: Option<Vec<String>>,
    #[serde(default)]
    pub initial_tool_names: Vec<String>,
    #[serde(default)]
    pub discoverable_tool_names: Vec<String>,
    #[serde(default)]
    pub activated_tool_names: Vec<String>,
    #[serde(default)]
    pub hidden_tool_names: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_general_tool: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_protocol: Option<crate::llm::tool_call_protocol::ToolCallProtocolConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_limit: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_warning_threshold: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_token_tracking: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint_message_interval: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub general_description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discoverable_metadata_block: Option<String>,
    #[serde(default)]
    pub history_normalization: bool,
    /// Optional shape contract for `AgentLoopInput.context`.
    /// `None` (including all persisted configs) means untyped values with
    /// key-shape checks only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_schema: Option<Vec<crate::TemplateVariableDefinition>>,
    /// Unknown context key policy. `None` keeps lenient acceptance;
    /// `Some(true)` rejects unknown non-null keys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_strict: Option<bool>,
    /// Temporary execution mode of this run. `None` (including every
    /// persisted config written before this field existed) means a full
    /// agent run with caller-supplied exposure. `Some` forces the
    /// engine-side temporary policy: the exposure lists below are
    /// overridden, never merged, so a client cannot widen its own cage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporary_mode: Option<TemporaryMode>,
    /// Compaction engine selected for this execution. Snapshotted into the
    /// checkpoint so auto-resume rebuilds the same engine instance; `None`
    /// defers to the host's configured default at assembly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_engine: Option<String>,
    /// Private configuration blob passed to the engine factory on resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_engine_config: Option<serde_json::Value>,
    /// Volatile dynamic-context inputs captured at the task boundary.
    /// The tail is rendered per request from these inputs and never
    /// stored in conversation history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic_context: Option<crate::dynamic_context::DynamicContextInputs>,
}
