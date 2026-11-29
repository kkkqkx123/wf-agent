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

/// Effect category of a hook point, mirroring `events::EventCategory`.
///
/// - observable points are loss-tolerant and skip completeness checks;
///
///   `BEFORE_*` points are additionally trigger-closed (see
///   [`hook_allows_trigger`]): without a sync handler their fire is a
///   write-only audit event, so the config validator warns on handler-less
///   `BEFORE_*` definitions even though the category is observable;
/// - request points (the internal compression signal) need a sync handler;
///   trigger rules can never satisfy them (subscribing is rejected);
/// - mutated points (`ON_ERROR`, `WORKFLOW_BEFORE` / `WORKFLOW_AFTER`) need
///   an observer: a sync handler for in-step effects, or a trigger rule for
///   async post-processing. The config validator only sees hook configs, so
///   it warns whenever the sync handler is absent.
///
/// Unknown hook types default to `Observable` for forward compatibility.
pub fn hook_effect(hook_type: &str) -> crate::events::EventCategory {
    use crate::events::EventCategory;
    match hook_type {
        s if INTERNAL_SIGNAL_TYPES.contains(&s) => EventCategory::Request,
        // The two `BEFORE_*` chat points decide whether the guarded step runs
        // at all, so they are request-shaped: a sync handler is required and
        // trigger rules cannot substitute for it.
        "BEFORE_CHAT_TURN" | "BEFORE_TITLE_GENERATION" | "BEFORE_RECAP_GENERATION" => {
            EventCategory::Request
        }
        "ON_ERROR" | "WORKFLOW_BEFORE" | "WORKFLOW_AFTER" => EventCategory::Mutated,
        _ => EventCategory::Observable,
    }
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

/// Whether a veto at this hook point can block execution. The wired gate
/// points qualify (`BEFORE_EXECUTE` on the workflow node path,
/// `BEFORE_TOOL_CALL` on the agent tool path, the three chat `BEFORE_*`
/// points, and the internal `CONTEXT_COMPRESSION_REQUESTED` signal, where a
/// veto cancels the compression before the service takes over); at every
/// other point a veto is recorded on the audit event but the engine proceeds
/// as `Continue`.
pub fn is_gate_hook(hook_type: &str) -> bool {
    hook_type == "BEFORE_EXECUTE"
        || hook_type == "BEFORE_TOOL_CALL"
        || hook_type == BEFORE_CHAT_TURN
        || hook_type == BEFORE_TITLE_GENERATION
        || hook_type == BEFORE_RECAP_GENERATION
        || hook_type == CONTEXT_COMPRESSION_SIGNAL
}

/// Checkpoint timing requested by a hook-requested snapshot. Single source
/// of truth for every emitter so agent and workflow paths cannot drift.
/// Every known point maps explicitly; only truly unknown points resolve to
/// `Manual` so the strategy gate still applies instead of bypassing it.
pub fn hook_checkpoint_timing(hook_type: &str) -> crate::checkpoint::CheckpointTiming {
    use crate::checkpoint::CheckpointTiming;
    match hook_type {
        "BEFORE_TOOL_CALL" => CheckpointTiming::ToolBefore,
        "AFTER_TOOL_CALL" => CheckpointTiming::ToolAfter,
        "BEFORE_ITERATION" | "BEFORE_LLM_CALL" => CheckpointTiming::BeforeExecute,
        "AFTER_ITERATION" | "AFTER_LLM_CALL" => CheckpointTiming::AfterExecute,
        "AFTER_AGENT" | "SUBAGENT_STOP" | "WORKFLOW_AFTER" => CheckpointTiming::OnComplete,
        "BEFORE_EXECUTE" => CheckpointTiming::BeforeExecute,
        "AFTER_EXECUTE" => CheckpointTiming::AfterExecute,
        "ON_ERROR" => CheckpointTiming::OnError,
        "BEFORE_AGENT" | "BEFORE_USER_PROMPT" | "SUBAGENT_START" | "WORKFLOW_BEFORE" => {
            CheckpointTiming::Manual
        }
        // The chat session chain owns no checkpoint: a snapshot of a session
        // turn has no restore path, so these points never request one.
        s if CHAT_HOOK_TYPES.contains(&s) => CheckpointTiming::Manual,
        s if INTERNAL_SIGNAL_TYPES.contains(&s) => CheckpointTiming::Manual,
        _ => CheckpointTiming::Manual,
    }
}

/// Whether a trigger template may legally subscribe to a hook point
/// through the `HOOK_TRIGGERED` audit event.
///
/// Closed for the internal compression signal (owned synchronously by the
/// builtin compression service; subscribing is rejected at load time and
/// skipped by the listener at runtime, except the builtin template's
/// reserved-action match on the routed handoff copy) and for every `BEFORE_*` point
/// (trigger actions always run asynchronously after the hook and cannot
/// gate execution; the synchronous gate is a hook handler returning
/// `HookOutcome::Veto` at `BEFORE_EXECUTE` / `BEFORE_TOOL_CALL` / the
/// compression signal, see `wf-execution-shared::hooks`). Open for all other known points
/// (typically the `AFTER_*` counterparts) and for forward-compatible
/// unknown types (matched only when something fires them, which unknown
/// types never do).
pub fn hook_allows_trigger(hook_type: &str) -> bool {
    if hook_type == CONTEXT_COMPRESSION_SIGNAL {
        return false;
    }
    if INTERNAL_SIGNAL_TYPES.contains(&hook_type) {
        return false;
    }
    !hook_type.starts_with("BEFORE_")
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
///   Per-form extras (`event_name` deprecation, tool `parallel` /
///   `continue_on_error`) stay on their own types and never enter this model.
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

    /// Workflow form: `condition` narrows from `Option<Value>` to
    /// `Option<String>` (only a string expression is meaningful); defaults
    /// are priority 0 and enabled true.
    pub fn from_workflow(config: &HookPointConfig) -> Self {
        Self {
            hook_type: config.hook_type.clone(),
            condition: config
                .condition
                .as_ref()
                .and_then(|v| v.as_str())
                .map(ToString::to_string),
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<serde_json::Value>,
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
            condition: Some(serde_json::json!("flag")),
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
    fn workflow_non_string_condition_narrows_to_none() {
        let workflow = HookPointConfig {
            hook_type: "AFTER_TOOL_CALL".to_string(),
            condition: Some(serde_json::json!({"expr": "flag"})),
            event_payload: None,
            enabled: Some(false),
            priority: None,
            create_checkpoint: None,
            checkpoint_description: None,
            handler: None,
        };
        let spec = CanonicalHookSpec::from_workflow(&workflow);
        assert_eq!(spec.condition, None);
        assert!(!spec.enabled);
        assert_eq!(spec.priority, 0);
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
