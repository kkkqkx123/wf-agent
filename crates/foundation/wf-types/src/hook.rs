use serde::{Deserialize, Serialize};

/// Agent loop hook types (fired by the agent engine at iteration / LLM /
/// tool-call / loop boundaries).
///
/// Single source of truth for known hook types; the runtime pipeline in
/// `wf-execution-shared` re-exports these and config validation
/// (`wf-agent`, `wf-config`) references [`is_known_hook_point`].
pub const AGENT_HOOK_TYPES: &[&str] = &[
    "BEFORE_ITERATION",
    "AFTER_ITERATION",
    "BEFORE_LLM_CALL",
    "AFTER_LLM_CALL",
    "BEFORE_TOOL_CALL",
    "AFTER_TOOL_CALL",
    "BEFORE_AGENT",
    "AFTER_AGENT",
    // Sub-agent lifecycle observation points: fired by the triggered-agent
    // manager on the parent entity's hook configuration (START when the child
    // is created, STOP when its execution settles).
    "SUBAGENT_START",
    "SUBAGENT_STOP",
    // User input boundary: fired when a user prompt enters the loop, before
    // the start event.
    "BEFORE_USER_PROMPT",
];

/// Internal engine signal points: named hook types that are not part of the
/// user-facing hook config vocabulary. The engine dispatches them so builtin
/// services (e.g. context compression) registered as handlers are notified
/// synchronously; the audit event is a persistence and observability copy
/// only and must not be used as a functional trigger source by user
/// templates. The compression adapter additionally publishes a routed handoff
/// copy carrying the snapshot, which only the builtin compression template
/// matches (reserved action; user subscriptions stay rejected).
pub const INTERNAL_SIGNAL_TYPES: &[&str] = &["CONTEXT_COMPRESSION_REQUESTED"];

/// Hook type of the engine's internal context-compression signal: the engine
/// dispatches it synchronously when a named message array exceeds its token
/// limit (or a forced safety-net request fires) and the builtin compression
/// service takes over immediately by publishing the routed handoff for the
/// listener route. The `CONTEXT_COMPRESSION_REQUESTED` event is the audit and
/// persistence copy; user trigger templates should not subscribe to it for
/// functional work.
pub const CONTEXT_COMPRESSION_SIGNAL: &str = "CONTEXT_COMPRESSION_REQUESTED";

/// Sub-agent lifecycle start: fired by the triggered-agent manager once the
/// child entity is created and registered on the parent.
pub const SUBAGENT_START: &str = "SUBAGENT_START";

/// Sub-agent lifecycle stop: fired once a child execution settles (success,
/// failure, timeout or parent abort).
pub const SUBAGENT_STOP: &str = "SUBAGENT_STOP";

/// User input boundary: fired when a user prompt enters the loop, before the
/// start event.
pub const BEFORE_USER_PROMPT: &str = "BEFORE_USER_PROMPT";

/// Workflow hook types. `BEFORE_EXECUTE` / `AFTER_EXECUTE` fire per node;
/// `ON_ERROR` fires when a node fails; `WORKFLOW_BEFORE` / `WORKFLOW_AFTER`
/// fire once around the whole execution.
pub const WORKFLOW_HOOK_TYPES: &[&str] = &[
    "BEFORE_EXECUTE",
    "AFTER_EXECUTE",
    "ON_ERROR",
    "WORKFLOW_BEFORE",
    "WORKFLOW_AFTER",
];

/// Chat session hook types: the tool-free session chain (`wf-api` chat and
/// conversation-tree turns) plus the two side generations it spawns.
///
/// These points are fired with an empty static definition list, so only
/// dynamically registered handlers (plugin `hook-handler` contributions)
/// are notified. A chat session carries no hook configuration surface: the
/// policy that wants to gate a turn lives in a plugin, not in per-session
/// config.
pub const CHAT_HOOK_TYPES: &[&str] = &[
    "BEFORE_CHAT_TURN",
    "AFTER_CHAT_TURN",
    "BEFORE_TITLE_GENERATION",
    "BEFORE_RECAP_GENERATION",
];

/// Which engine chain fires a hook point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookPointFamily {
    Agent,
    Workflow,
    Chat,
    Internal,
}

/// Permission domain a plugin must hold to register a handler at a gate
/// point. Decoupled from the plugin manifest permission type so this
/// vocabulary crate stays free of plugin-facing dependencies; the plugin
/// bridge maps each domain onto its manifest permissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookGatePermission {
    /// The point is not a gate; no permission is required.
    None,
    /// Tool and node execution gates.
    Tool,
    /// The internal compression signal.
    Compression,
    /// Chat session turn and side-generation gates.
    Chat,
}

/// Classification facts for one hook point. This table is the single
/// source of truth for every classification question the engine, config
/// validation and plugin admission ask about a point; classification
/// functions below only look entries up here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookPointDescriptor {
    pub name: &'static str,
    pub family: HookPointFamily,
    pub gate: bool,
    pub effect: crate::events::EventCategory,
    pub trigger_open: bool,
    pub checkpoint_timing: crate::checkpoint::CheckpointTiming,
    pub gate_permission: HookGatePermission,
}

/// Every known hook point with its classification facts, grouped by the
/// chain that fires it. Adding a point means adding one entry here plus
/// its name in the matching family roster above; a coverage test keeps
/// the two in lockstep.
///
/// Effect categories mirror `events::EventCategory`: observable points
/// are loss-tolerant, request points need a sync handler to be usable at
/// all, and mutated points need a sync handler or an async trigger rule.
/// Trigger-closed points publish no usable audit subscription: without a
/// sync handler their fire has no consumer at all. The compression signal
/// entry carries the registration-order fact that the compression service
/// adapter is notified by name after the fire-pipeline observers, so
/// observer vetoes always precede the takeover.
pub const HOOK_POINT_DESCRIPTORS: &[HookPointDescriptor] = &[
    // Agent loop chain.
    HookPointDescriptor {
        name: "BEFORE_ITERATION",
        family: HookPointFamily::Agent,
        gate: false,
        effect: crate::events::EventCategory::Observable,
        trigger_open: false,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::BeforeExecute,
        gate_permission: HookGatePermission::None,
    },
    HookPointDescriptor {
        name: "AFTER_ITERATION",
        family: HookPointFamily::Agent,
        gate: false,
        effect: crate::events::EventCategory::Observable,
        trigger_open: true,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::AfterExecute,
        gate_permission: HookGatePermission::None,
    },
    HookPointDescriptor {
        name: "BEFORE_LLM_CALL",
        family: HookPointFamily::Agent,
        gate: false,
        effect: crate::events::EventCategory::Observable,
        trigger_open: false,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::BeforeExecute,
        gate_permission: HookGatePermission::None,
    },
    HookPointDescriptor {
        name: "AFTER_LLM_CALL",
        family: HookPointFamily::Agent,
        gate: false,
        effect: crate::events::EventCategory::Observable,
        trigger_open: true,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::AfterExecute,
        gate_permission: HookGatePermission::None,
    },
    HookPointDescriptor {
        name: "BEFORE_TOOL_CALL",
        family: HookPointFamily::Agent,
        gate: true,
        effect: crate::events::EventCategory::Observable,
        trigger_open: false,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::ToolBefore,
        gate_permission: HookGatePermission::Tool,
    },
    HookPointDescriptor {
        name: "AFTER_TOOL_CALL",
        family: HookPointFamily::Agent,
        gate: false,
        effect: crate::events::EventCategory::Observable,
        trigger_open: true,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::ToolAfter,
        gate_permission: HookGatePermission::None,
    },
    HookPointDescriptor {
        name: "BEFORE_AGENT",
        family: HookPointFamily::Agent,
        gate: false,
        effect: crate::events::EventCategory::Observable,
        trigger_open: false,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::Manual,
        gate_permission: HookGatePermission::None,
    },
    HookPointDescriptor {
        name: "AFTER_AGENT",
        family: HookPointFamily::Agent,
        gate: false,
        effect: crate::events::EventCategory::Observable,
        trigger_open: true,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::OnComplete,
        gate_permission: HookGatePermission::None,
    },
    HookPointDescriptor {
        name: "SUBAGENT_START",
        family: HookPointFamily::Agent,
        gate: false,
        effect: crate::events::EventCategory::Observable,
        trigger_open: true,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::Manual,
        gate_permission: HookGatePermission::None,
    },
    HookPointDescriptor {
        name: "SUBAGENT_STOP",
        family: HookPointFamily::Agent,
        gate: false,
        effect: crate::events::EventCategory::Observable,
        trigger_open: true,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::OnComplete,
        gate_permission: HookGatePermission::None,
    },
    HookPointDescriptor {
        name: "BEFORE_USER_PROMPT",
        family: HookPointFamily::Agent,
        gate: false,
        effect: crate::events::EventCategory::Observable,
        trigger_open: false,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::Manual,
        gate_permission: HookGatePermission::None,
    },
    // Workflow chain.
    HookPointDescriptor {
        name: "BEFORE_EXECUTE",
        family: HookPointFamily::Workflow,
        gate: true,
        effect: crate::events::EventCategory::Observable,
        trigger_open: false,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::BeforeExecute,
        gate_permission: HookGatePermission::Tool,
    },
    HookPointDescriptor {
        name: "AFTER_EXECUTE",
        family: HookPointFamily::Workflow,
        gate: false,
        effect: crate::events::EventCategory::Observable,
        trigger_open: true,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::AfterExecute,
        gate_permission: HookGatePermission::None,
    },
    HookPointDescriptor {
        name: "ON_ERROR",
        family: HookPointFamily::Workflow,
        gate: false,
        effect: crate::events::EventCategory::Mutated,
        trigger_open: true,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::OnError,
        gate_permission: HookGatePermission::None,
    },
    HookPointDescriptor {
        name: "WORKFLOW_BEFORE",
        family: HookPointFamily::Workflow,
        gate: false,
        effect: crate::events::EventCategory::Mutated,
        trigger_open: true,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::Manual,
        gate_permission: HookGatePermission::None,
    },
    HookPointDescriptor {
        name: "WORKFLOW_AFTER",
        family: HookPointFamily::Workflow,
        gate: false,
        effect: crate::events::EventCategory::Mutated,
        trigger_open: true,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::OnComplete,
        gate_permission: HookGatePermission::None,
    },
    // Chat session chain. The before-side decides whether the guarded
    // step runs at all (request-shaped), so it requires a sync handler.
    HookPointDescriptor {
        name: "BEFORE_CHAT_TURN",
        family: HookPointFamily::Chat,
        gate: true,
        effect: crate::events::EventCategory::Request,
        trigger_open: false,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::Manual,
        gate_permission: HookGatePermission::Chat,
    },
    HookPointDescriptor {
        name: "AFTER_CHAT_TURN",
        family: HookPointFamily::Chat,
        gate: false,
        effect: crate::events::EventCategory::Observable,
        trigger_open: true,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::Manual,
        gate_permission: HookGatePermission::None,
    },
    HookPointDescriptor {
        name: "BEFORE_TITLE_GENERATION",
        family: HookPointFamily::Chat,
        gate: true,
        effect: crate::events::EventCategory::Request,
        trigger_open: false,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::Manual,
        gate_permission: HookGatePermission::Chat,
    },
    HookPointDescriptor {
        name: "BEFORE_RECAP_GENERATION",
        family: HookPointFamily::Chat,
        gate: true,
        effect: crate::events::EventCategory::Request,
        trigger_open: false,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::Manual,
        gate_permission: HookGatePermission::Chat,
    },
    // Internal engine signal.
    HookPointDescriptor {
        name: "CONTEXT_COMPRESSION_REQUESTED",
        family: HookPointFamily::Internal,
        gate: true,
        effect: crate::events::EventCategory::Request,
        trigger_open: false,
        checkpoint_timing: crate::checkpoint::CheckpointTiming::Manual,
        gate_permission: HookGatePermission::Compression,
    },
];

/// Classification entry for a hook point, or `None` for a name the
/// vocabulary does not know. Callers that need a classification for
/// arbitrary names use the per-question functions below, which supply
/// the forward-compatible defaults for unknown names.
pub fn hook_point_descriptor(hook_type: &str) -> Option<&'static HookPointDescriptor> {
    HOOK_POINT_DESCRIPTORS
        .iter()
        .find(|descriptor| descriptor.name == hook_type)
}

/// Permission domain required to register a handler at a hook point:
/// the descriptor's gate permission for known points, `None` for
/// non-gate and unknown points.
pub fn hook_gate_permission(hook_type: &str) -> HookGatePermission {
    hook_point_descriptor(hook_type).map_or(HookGatePermission::None, |d| d.gate_permission)
}

/// Fired before a user turn enters the session store: a gate for compliance,
/// quota and session-level preconditions. A veto rejects the turn before any
/// message is written.
pub const BEFORE_CHAT_TURN: &str = "BEFORE_CHAT_TURN";

/// Fired after a turn's answer settled into the conversation: observation
/// only (length, state, duration). A veto here is recorded, not honored.
pub const AFTER_CHAT_TURN: &str = "AFTER_CHAT_TURN";

/// Fired before a session title is generated. A veto skips generation so a
/// plugin can supply the title itself or keep the stored one.
pub const BEFORE_TITLE_GENERATION: &str = "BEFORE_TITLE_GENERATION";

/// Fired before a session recap is generated. A veto skips generation.
pub const BEFORE_RECAP_GENERATION: &str = "BEFORE_RECAP_GENERATION";

/// Whether the hook type is a known agent or workflow hook type. Config
/// validation uses this as the single source of truth; unknown types are
/// rejected at config boundaries.
pub fn is_known_hook_point(hook_type: &str) -> bool {
    AGENT_HOOK_TYPES.contains(&hook_type)
        || WORKFLOW_HOOK_TYPES.contains(&hook_type)
        || CHAT_HOOK_TYPES.contains(&hook_type)
        || INTERNAL_SIGNAL_TYPES.contains(&hook_type)
}

/// Pure priority check shared by every hook validation entry.
pub fn validate_hook_priority(priority: i32) -> Result<(), String> {
    if priority < 0 {
        return Err(format!("priority {priority} must be >= 0"));
    }
    Ok(())
}

/// Pure handler-name check shared by every hook validation entry.
pub fn validate_hook_handler_name(handler: Option<&str>) -> Result<(), String> {
    if handler.is_some_and(|h| h.trim().is_empty()) {
        return Err("handler must not be empty".to_string());
    }
    Ok(())
}

/// Pure payload template check shared by every hook validation entry.
pub fn validate_payload_template_syntax(payload: &serde_json::Value) -> Result<(), String> {
    match payload {
        serde_json::Value::String(s) => validate_hook_template_string(s),
        serde_json::Value::Object(map) => {
            for value in map.values() {
                validate_payload_template_syntax(value)?;
            }
            Ok(())
        }
        serde_json::Value::Array(items) => {
            for value in items {
                validate_payload_template_syntax(value)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn validate_hook_template_string(template: &str) -> Result<(), String> {
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err("payload contains unclosed template expression".to_string());
        };
        let path = after[..end].trim();
        if path.is_empty() {
            return Err("payload contains empty template expression".to_string());
        }
        if let Some(reason) = validate_hook_template_path(path) {
            return Err(format!(
                "payload contains invalid template path '{path}': {reason}"
            ));
        }
        rest = &after[end + 2..];
    }
    if rest.contains("}}") {
        return Err("payload contains stray template close without open".to_string());
    }
    Ok(())
}

fn validate_hook_template_path(path: &str) -> Option<String> {
    crate::template::validate_template_path(path)
}

/// Effect category of a hook point, read from its descriptor.
///
/// Observable points are loss-tolerant and skip completeness checks, but
/// trigger-closed observable points still need a sync handler to have any
/// consumer at all (see [`hook_handler_gap`]). Request and mutated points
/// need a sync handler for in-step effects; mutated points can also be
/// satisfied asynchronously by a trigger rule.
///
/// Unknown hook types default to `Observable` for forward compatibility.
pub fn hook_effect(hook_type: &str) -> crate::events::EventCategory {
    hook_point_descriptor(hook_type).map_or(crate::events::EventCategory::Observable, |d| d.effect)
}

/// Whether a hook point requires a sync handler to be considered
/// completely wired. Only request and mutated points do; observability
/// points are usable on demand with zero subscribers.
///
/// This is a handler-only check: a trigger rule matching the
/// `HOOK_TRIGGERED` audit event runs asynchronously after the fire and can
/// never substitute for synchronous handling (and for the compression
/// signal or `BEFORE_*` points such a rule is rejected outright, see
/// [`hook_allows_trigger`]). Callers that only need async observation
/// should consult trigger subscriptions instead.
pub fn hook_requires_handler(hook_type: &str) -> bool {
    !matches!(
        hook_effect(hook_type),
        crate::events::EventCategory::Observable
    )
}

/// Whether a veto at this hook point can block execution, read from its
/// descriptor. Gate points are the wired veto points (workflow node,
/// tool call, chat turn and side generations, and the internal
/// compression signal, where a veto cancels the compression before the
/// service takes over); at every other point a veto is recorded on the
/// audit event but the engine proceeds as `Continue`.
pub fn is_gate_hook(hook_type: &str) -> bool {
    hook_point_descriptor(hook_type).is_some_and(|descriptor| descriptor.gate)
}

/// Checkpoint timing requested by a hook-requested snapshot, read from
/// the point's descriptor so every emitter agrees. Unknown points resolve
/// to `Manual` so the strategy gate still applies instead of bypassing it.
pub fn hook_checkpoint_timing(hook_type: &str) -> crate::checkpoint::CheckpointTiming {
    hook_point_descriptor(hook_type).map_or(crate::checkpoint::CheckpointTiming::Manual, |d| {
        d.checkpoint_timing.clone()
    })
}

/// Whether a trigger template may legally subscribe to a hook point
/// through the `HOOK_TRIGGERED` audit event, read from its descriptor.
///
/// Closed for the internal compression signal (owned synchronously by the
/// builtin compression service; subscribing is rejected at load time and
/// skipped by the listener at runtime, except the builtin template's
/// reserved-action match on the routed handoff copy) and for the
/// pre-step points (trigger actions always run asynchronously after the
/// hook and cannot gate execution; the synchronous gate is a hook handler
/// returning a veto). Open for the remaining known points (typically the
/// after-step counterparts) and for forward-compatible unknown types
/// (matched only when something fires them, which unknown types never do).
pub fn hook_allows_trigger(hook_type: &str) -> bool {
    hook_point_descriptor(hook_type).is_none_or(|descriptor| descriptor.trigger_open)
}

/// How a handler-less hook definition at a point is wired. Config
/// validation uses this single classification so every form warns with
/// the same facts:
///
/// - [`HookHandlerGap::NeedsSyncHandler`]: the point is request- or
///   mutated-shaped, so without a sync handler in-step effects never
///   happen (a trigger rule can only observe asynchronously after the
///   fire, and never for request points);
/// - [`HookHandlerGap::TriggerClosedNoConsumer`]: the point is
///   trigger-closed, so without a sync handler the fire publishes no
///   audit event with any consumer and the definition does nothing;
/// - `None`: the definition is complete as an async observation point
///   (trigger-open observable) or already carries a handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookHandlerGap {
    NeedsSyncHandler,
    TriggerClosedNoConsumer,
}

/// Classify the handler absence of one hook definition.
pub fn hook_handler_gap(hook_type: &str, has_handler: bool) -> Option<HookHandlerGap> {
    if has_handler {
        return None;
    }
    if hook_requires_handler(hook_type) {
        return Some(HookHandlerGap::NeedsSyncHandler);
    }
    if !hook_allows_trigger(hook_type) {
        return Some(HookHandlerGap::TriggerClosedNoConsumer);
    }
    None
}

/// Authoritative hook model: single source of truth for the hook
/// vocabulary shared by the four config forms (workflow `HookPointConfig`,
/// agent `AgentHookConfig`, static `HookPointStaticConfig`, tool-callback
/// `wf-tools::HookConfig`).
///
/// Authoritative field set and value rules (frozen by the winner-mechanism
/// phase; every form must map onto these without behavior change):
/// - `hook_type`: canonical wire name (`is_known_hook_point` decides
///   known vs rejected; unknown is rejected at config boundaries).
/// - `condition`: optional expression string evaluated against the hook
///   context (`None` always matches).
/// - `enabled`: concrete bool (absent means true in every config form).
/// - `priority`: global notification order across static `handler`-named
///   definitions and dynamically registered type handlers (higher notifies
///   first; static entries win ties). Priority never decides whether a
///   handler runs (every passing handler runs). Its only effect is the
///   notification order, hence the audit summary order and the veto-reason
///   join order. Negative values are rejected at load time.
/// - `payload`: optional payload template surfaced on the `HOOK_TRIGGERED`
///   audit event (workflow/agent `event_payload`, tool `payload`).
/// - `handler`: optional synchronous handler name; the handler completes
///   before the `HOOK_TRIGGERED` audit event is published, so a trigger
///   template matching that event always starts after the handler (trigger
///   completion itself is not awaited by the engine).
///
/// This model is the complete field set: the four forms differ only in
/// their serde defaults and storage, and no form carries private fields
/// into the model (form-specific execution options stay on their own
/// types and are consumed at conversion time, never widening the model).
#[derive(Debug, Clone, PartialEq)]
pub struct CanonicalHookSpec {
    pub hook_type: String,
    pub condition: Option<String>,
    pub enabled: bool,
    pub priority: i32,
    pub payload: Option<serde_json::Value>,
    pub handler: Option<String>,
    /// Opt-in checkpoint mark: when `Some(true)` the engine creates a
    /// strategy-gated checkpoint after the hook fires. Carried end to end
    /// from config forms into the executable definition; `None`/false
    /// means no checkpoint request.
    pub create_checkpoint: Option<bool>,
    pub checkpoint_description: Option<String>,
}

impl CanonicalHookSpec {
    /// Build from explicit parts (used by the tool-callback form, which
    /// lives outside `wf-types` and keeps its own extras).
    pub fn from_parts(
        hook_type: String,
        condition: Option<String>,
        enabled: bool,
        priority: i32,
        payload: Option<serde_json::Value>,
        handler: Option<String>,
    ) -> Self {
        Self {
            hook_type,
            condition,
            enabled,
            priority,
            payload,
            handler,
            create_checkpoint: None,
            checkpoint_description: None,
        }
    }

    /// Workflow form: fields map one to one (the workflow form's
    /// condition is already an expression string; other JSON shapes are
    /// rejected when the workflow definition is parsed); defaults are
    /// priority 0 and enabled true.
    pub fn from_workflow(config: &HookPointConfig) -> Self {
        Self {
            hook_type: config.hook_type.clone(),
            condition: config.condition.clone(),
            enabled: config.enabled.unwrap_or(true),
            priority: config.priority.unwrap_or(0),
            payload: config.event_payload.clone(),
            handler: config.handler.clone(),
            create_checkpoint: config.create_checkpoint,
            checkpoint_description: config.checkpoint_description.clone(),
        }
    }

    /// Static serialization form: fields already match the model, only
    /// defaults are applied.
    pub fn from_static(config: &HookPointStaticConfig) -> Self {
        Self {
            hook_type: config.hook_type.clone(),
            condition: config.condition.clone(),
            enabled: config.enabled.unwrap_or(true),
            priority: config.priority.unwrap_or(0),
            payload: config.event_payload.clone(),
            handler: config.handler.clone(),
            create_checkpoint: config.create_checkpoint,
            checkpoint_description: config.checkpoint_description.clone(),
        }
    }

    /// Agent form: the wire name comes from `AgentHookType::as_str`.
    pub fn from_agent(config: &crate::agent::AgentHookConfig) -> Self {
        Self {
            hook_type: config.hook_type_name().to_string(),
            condition: config.condition.clone(),
            enabled: config.enabled.unwrap_or(true),
            priority: config.priority.unwrap_or(0),
            payload: config.event_payload.clone(),
            handler: config.handler.clone(),
            create_checkpoint: config.create_checkpoint,
            checkpoint_description: config.checkpoint_description.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct HookPointConfig {
    /// Delivery model: the synchronous `handler` path runs first (engine
    /// awaits it); the `HOOK_TRIGGERED` audit event is published after the
    /// handler barrier, so a trigger template matching it always starts
    /// after the handler while its completion is not awaited. The sync path
    /// is for fast local observation; the async path is for delay-tolerant
    /// side effects whose outcome must commute with the engine's next step.
    pub hook_type: String,
    /// Optional condition expression string evaluated against the hook
    /// context. The type is a string on purpose: a non-string value is a
    /// malformed workflow definition and is rejected at parse time
    /// instead of being silently treated as unconditional.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_payload: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub create_checkpoint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint_description: Option<String>,
    /// Optional name of a runtime-registered hook handler; when set the
    /// engine notifies it synchronously at this hook point, before the
    /// `HOOK_TRIGGERED` audit event is published (a matching trigger
    /// template starts after the handler; its completion is not awaited).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handler: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct HookPointStaticConfig {
    pub hook_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_payload: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub create_checkpoint: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint_description: Option<String>,
    /// Optional name of a runtime-registered hook handler; when set the
    /// engine notifies it synchronously at this hook point, before the
    /// `HOOK_TRIGGERED` audit event is published (a matching trigger
    /// template starts after the handler; its completion is not awaited).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handler: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observability_hooks_skip_handler_check() {
        for hook in [
            "BEFORE_ITERATION",
            "AFTER_TOOL_CALL",
            "BEFORE_EXECUTE",
            "SUBAGENT_START",
        ] {
            assert!(
                !hook_requires_handler(hook),
                "{hook} must be usable with zero subscribers"
            );
        }
    }

    #[test]
    fn gate_points_cover_tools_nodes_and_compression() {
        assert!(is_gate_hook("BEFORE_EXECUTE"));
        assert!(is_gate_hook("BEFORE_TOOL_CALL"));
        assert!(is_gate_hook(CONTEXT_COMPRESSION_SIGNAL));
        assert!(!is_gate_hook("AFTER_TOOL_CALL"));
        assert!(!is_gate_hook("SOME_FUTURE_HOOK"));
    }

    #[test]
    fn request_and_mutated_hooks_require_handler() {
        assert!(hook_requires_handler("CONTEXT_COMPRESSION_REQUESTED"));
        assert!(hook_requires_handler("ON_ERROR"));
        assert!(hook_requires_handler("WORKFLOW_BEFORE"));
    }

    #[test]
    fn unknown_hooks_default_to_observable() {
        assert!(!hook_requires_handler("SOME_FUTURE_HOOK"));
    }

    #[test]
    fn trigger_closed_points_are_before_and_compression() {
        for hook in [
            "BEFORE_ITERATION",
            "BEFORE_TOOL_CALL",
            "BEFORE_LLM_CALL",
            "BEFORE_AGENT",
            "BEFORE_EXECUTE",
            "BEFORE_USER_PROMPT",
            "CONTEXT_COMPRESSION_REQUESTED",
        ] {
            assert!(!hook_allows_trigger(hook), "{hook} must be trigger-closed");
        }
        for hook in [
            "AFTER_ITERATION",
            "AFTER_TOOL_CALL",
            "AFTER_AGENT",
            "AFTER_EXECUTE",
            "ON_ERROR",
            "WORKFLOW_BEFORE",
            "SUBAGENT_START",
        ] {
            assert!(hook_allows_trigger(hook), "{hook} must stay trigger-open");
        }
    }

    #[test]
    fn four_forms_converge_to_canonical_spec() {
        let workflow = HookPointConfig {
            hook_type: "AFTER_TOOL_CALL".to_string(),
            condition: Some("flag".to_string()),
            event_payload: Some(serde_json::json!({"k": 1})),
            enabled: None,
            priority: Some(7),
            create_checkpoint: None,
            checkpoint_description: None,
            handler: Some("h".to_string()),
        };
        let static_form = HookPointStaticConfig {
            hook_type: "AFTER_TOOL_CALL".to_string(),
            condition: Some("flag".to_string()),
            event_payload: Some(serde_json::json!({"k": 1})),
            enabled: None,
            priority: Some(7),
            create_checkpoint: None,
            checkpoint_description: None,
            handler: Some("h".to_string()),
        };
        let agent = crate::agent::AgentHookConfig {
            hook_type: crate::agent::hook::AgentHookType::AfterToolCall,
            condition: Some("flag".to_string()),
            event_payload: Some(serde_json::json!({"k": 1})),
            enabled: None,
            priority: Some(7),
            create_checkpoint: None,
            checkpoint_description: None,
            handler: Some("h".to_string()),
        };
        let tool = CanonicalHookSpec::from_parts(
            "AFTER_TOOL_CALL".to_string(),
            Some("flag".to_string()),
            true,
            7,
            Some(serde_json::json!({"k": 1})),
            Some("h".to_string()),
        );
        let expected = CanonicalHookSpec {
            hook_type: "AFTER_TOOL_CALL".to_string(),
            condition: Some("flag".to_string()),
            enabled: true,
            priority: 7,
            payload: Some(serde_json::json!({"k": 1})),
            handler: Some("h".to_string()),
            create_checkpoint: None,
            checkpoint_description: None,
        };
        assert_eq!(CanonicalHookSpec::from_workflow(&workflow), expected);
        assert_eq!(CanonicalHookSpec::from_static(&static_form), expected);
        assert_eq!(CanonicalHookSpec::from_agent(&agent), expected);
        assert_eq!(tool, expected);
    }

    #[test]
    fn workflow_non_string_condition_rejected_at_parse() {
        let parsed: Result<HookPointConfig, _> =
            serde_json::from_str(r#"{"hook_type":"AFTER_TOOL_CALL","condition":{"expr":"flag"}}"#);
        assert!(parsed.is_err(), "non-string condition must not parse");
        let parsed: Result<HookPointConfig, _> =
            serde_json::from_str(r#"{"hook_type":"AFTER_TOOL_CALL","condition":"flag"}"#);
        let workflow = parsed.expect("string condition parses");
        let spec = CanonicalHookSpec::from_workflow(&workflow);
        assert_eq!(spec.condition.as_deref(), Some("flag"));
        assert!(spec.enabled);
        assert_eq!(spec.priority, 0);
    }

    #[test]
    fn descriptors_cover_every_family_roster_exactly_once() {
        let rosters: [(HookPointFamily, &[&str]); 4] = [
            (HookPointFamily::Agent, AGENT_HOOK_TYPES),
            (HookPointFamily::Workflow, WORKFLOW_HOOK_TYPES),
            (HookPointFamily::Chat, CHAT_HOOK_TYPES),
            (HookPointFamily::Internal, INTERNAL_SIGNAL_TYPES),
        ];
        for (family, roster) in rosters {
            let described: Vec<&str> = HOOK_POINT_DESCRIPTORS
                .iter()
                .filter(|d| d.family == family)
                .map(|d| d.name)
                .collect();
            assert_eq!(
                described.as_slice(),
                roster,
                "{family:?} descriptors must match its roster one to one"
            );
        }
        for descriptor in HOOK_POINT_DESCRIPTORS {
            assert!(is_known_hook_point(descriptor.name));
            if descriptor.gate {
                assert!(
                    !descriptor.trigger_open,
                    "gate point {} must be trigger-closed",
                    descriptor.name
                );
                assert_ne!(
                    descriptor.gate_permission,
                    HookGatePermission::None,
                    "gate point {} must name a permission domain",
                    descriptor.name
                );
            }
        }
    }

    #[test]
    fn handler_gap_classifies_handler_less_definitions() {
        assert_eq!(
            hook_handler_gap("ON_ERROR", false),
            Some(HookHandlerGap::NeedsSyncHandler)
        );
        assert_eq!(
            hook_handler_gap(CONTEXT_COMPRESSION_SIGNAL, false),
            Some(HookHandlerGap::NeedsSyncHandler)
        );
        assert_eq!(
            hook_handler_gap("BEFORE_EXECUTE", false),
            Some(HookHandlerGap::TriggerClosedNoConsumer)
        );
        assert_eq!(hook_handler_gap("AFTER_EXECUTE", false), None);
        assert_eq!(hook_handler_gap("BEFORE_EXECUTE", true), None);
        assert_eq!(hook_handler_gap("SOME_FUTURE_HOOK", false), None);
    }

    #[test]
    fn payload_template_rejects_invalid_paths() {
        assert!(validate_payload_template_syntax(&serde_json::json!("hi {{user.name}}")).is_ok());
        assert!(validate_payload_template_syntax(&serde_json::json!("hi {{items.0}}")).is_ok());
        assert!(validate_payload_template_syntax(&serde_json::json!("hi {{a..b}}")).is_err());
        assert!(validate_payload_template_syntax(&serde_json::json!("hi {{9bad}}")).is_err());
        assert!(validate_payload_template_syntax(&serde_json::json!("hi {{unclosed}}")).is_ok());
    }

    #[test]
    fn checkpoint_timing_covers_known_points() {
        use crate::checkpoint::CheckpointTiming;
        let expected: &[(&str, CheckpointTiming)] = &[
            ("BEFORE_ITERATION", CheckpointTiming::BeforeExecute),
            ("AFTER_ITERATION", CheckpointTiming::AfterExecute),
            ("BEFORE_LLM_CALL", CheckpointTiming::BeforeExecute),
            ("AFTER_LLM_CALL", CheckpointTiming::AfterExecute),
            ("BEFORE_TOOL_CALL", CheckpointTiming::ToolBefore),
            ("AFTER_TOOL_CALL", CheckpointTiming::ToolAfter),
            ("BEFORE_AGENT", CheckpointTiming::Manual),
            ("AFTER_AGENT", CheckpointTiming::OnComplete),
            ("SUBAGENT_START", CheckpointTiming::Manual),
            ("SUBAGENT_STOP", CheckpointTiming::OnComplete),
            ("BEFORE_USER_PROMPT", CheckpointTiming::Manual),
            ("BEFORE_EXECUTE", CheckpointTiming::BeforeExecute),
            ("AFTER_EXECUTE", CheckpointTiming::AfterExecute),
            ("ON_ERROR", CheckpointTiming::OnError),
            ("WORKFLOW_BEFORE", CheckpointTiming::Manual),
            ("WORKFLOW_AFTER", CheckpointTiming::OnComplete),
            ("CONTEXT_COMPRESSION_REQUESTED", CheckpointTiming::Manual),
        ];
        for (hook_type, timing) in expected {
            assert_eq!(
                &hook_checkpoint_timing(hook_type),
                timing,
                "{hook_type} must map to an explicit timing"
            );
        }
        for hook_type in AGENT_HOOK_TYPES
            .iter()
            .chain(WORKFLOW_HOOK_TYPES.iter())
            .chain(INTERNAL_SIGNAL_TYPES.iter())
        {
            assert!(
                expected.iter().any(|(name, _)| name == hook_type),
                "{hook_type} must have an explicit timing entry"
            );
        }
        assert_eq!(
            hook_checkpoint_timing("SOME_FUTURE_HOOK"),
            CheckpointTiming::Manual
        );
    }

    #[test]
    fn chat_points_are_known_and_gate_the_before_side() {
        for hook in CHAT_HOOK_TYPES {
            assert!(is_known_hook_point(hook), "{hook} must be known");
            assert_eq!(
                hook_checkpoint_timing(hook),
                crate::checkpoint::CheckpointTiming::Manual,
                "{hook} belongs to a chain without checkpoints"
            );
        }
        assert!(is_gate_hook(BEFORE_CHAT_TURN));
        assert!(is_gate_hook(BEFORE_TITLE_GENERATION));
        assert!(is_gate_hook(BEFORE_RECAP_GENERATION));
        assert!(!is_gate_hook(AFTER_CHAT_TURN));
        assert!(hook_requires_handler(BEFORE_CHAT_TURN));
        assert!(!hook_requires_handler(AFTER_CHAT_TURN));
        assert!(!hook_allows_trigger(BEFORE_CHAT_TURN));
        assert!(hook_allows_trigger(AFTER_CHAT_TURN));
    }
}
