//! Plugin middleware port: one point, one envelope, one rewrite.
//!
//! Layering follows the approval port precedent: the contract lives in this
//! crate, the plugin-side onion chain lives in `wf-plugin`, and the adapter
//! is compiled into `wf-runtime`. Engines call [`MiddlewareChain::run`] and
//! never learn that plugins exist, so no engine crate gains a plugin
//! dependency.
//!
//! Failure posture: a plugin that fails, times out, panics on its own side or
//! returns an unusable payload never fails the caller. The chain keeps the
//! original value, logs a warning, and reports `applied = false`. This
//! mirrors the hook bridge and the "plugin failure must not block the
//! engine" policy; middleware is a shaping mechanism, not a gate.

use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use serde_json::Value;
use wf_types::enums::MiddlewarePhase;

/// Payload field carrying the injection point (a [`MiddlewarePhase`] string).
pub const FIELD_POINT: &str = "point";
/// Payload field carrying the caller's purpose marker.
pub const FIELD_PURPOSE: &str = "purpose";
/// Payload field carrying the attempt counter of the current turn.
pub const FIELD_ATTEMPT: &str = "attempt";
/// Payload field carrying the point-specific body: the only rewritable part.
pub const FIELD_BODY: &str = "body";

#[path = "middleware/llm.rs"]
pub mod llm;
#[path = "middleware/tool.rs"]
pub mod tool;

/// Why a point is being invoked. Plugins branch on it (a chat turn and an
/// agent iteration share the LLM points but not the shaping they need);
/// the host never branches on it except for observability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MiddlewarePurpose {
    /// Linear chat session turn (no tools).
    Chat,
    /// One agent iteration (tools available, checkpoint-aware).
    AgentIteration,
    /// One workflow node execution (LLM-based nodes call the LLM points
    /// with this purpose, not `AgentIteration`).
    WorkflowNode,
    /// Title generation for a conversation.
    Title,
    /// Recap / summary generation for a conversation.
    Recap,
    /// Read-only tool round: the model may look, not act.
    ReadonlyToolRound,
    /// Single-shot helper call (classification, extraction, …).
    SingleShot,
}

impl MiddlewarePurpose {
    /// Stable string carried in the payload.
    pub fn as_str(&self) -> &'static str {
        match self {
            MiddlewarePurpose::Chat => "chat",
            MiddlewarePurpose::AgentIteration => "agent_iteration",
            MiddlewarePurpose::WorkflowNode => "workflow_node",
            MiddlewarePurpose::Title => "title",
            MiddlewarePurpose::Recap => "recap",
            MiddlewarePurpose::ReadonlyToolRound => "readonly_tool_round",
            MiddlewarePurpose::SingleShot => "single_shot",
        }
    }
}

/// One middleware invocation: where, why, which attempt, and the rewritable
/// body. The host owns every field's meaning; plugins only see JSON.
#[derive(Debug, Clone)]
pub struct MiddlewareEnvelope {
    pub point: MiddlewarePhase,
    pub purpose: MiddlewarePurpose,
    /// Attempt counter within the current turn (0-based). Retries and tool
    /// loops increment it so a plugin can tell rounds apart.
    pub attempt: u32,
    /// Point-specific body: the only part a plugin may rewrite.
    pub body: Value,
}

impl MiddlewareEnvelope {
    pub fn new(point: MiddlewarePhase, purpose: MiddlewarePurpose, body: Value) -> Self {
        Self {
            point,
            purpose,
            attempt: 0,
            body,
        }
    }

    pub fn with_attempt(mut self, attempt: u32) -> Self {
        self.attempt = attempt;
        self
    }

    /// JSON handed to the plugin chain: metadata plus the body under
    /// [`FIELD_BODY`]. A plugin rewrites `body` and returns the whole object.
    pub fn to_payload(&self) -> Value {
        serde_json::json!({
            FIELD_POINT: self.point.as_str(),
            FIELD_PURPOSE: self.purpose.as_str(),
            FIELD_ATTEMPT: self.attempt,
            FIELD_BODY: self.body,
        })
    }
}

/// One middleware call failure. Carries the point so the warning names the
/// injection site without the caller building the message.
#[derive(Debug, thiserror::Error)]
pub enum MiddlewareError {
    #[error("middleware point `{point}` failed: {reason}")]
    Failed { point: String, reason: String },
    /// The chain returned something that is not a JSON object carrying
    /// [`FIELD_BODY`]; treated as a failure so a malformed rewrite falls
    /// back instead of silently wiping the payload.
    #[error("middleware point `{point}` returned an unusable payload: {reason}")]
    BadPayload { point: String, reason: String },
}

impl MiddlewareError {
    pub fn failed(point: &MiddlewarePhase, reason: impl std::fmt::Display) -> Self {
        MiddlewareError::Failed {
            point: point.as_str().to_string(),
            reason: reason.to_string(),
        }
    }
}

/// The port: one method, two semantics (continue with a possibly rewritten
/// body, or fail).
///
/// Chain orchestration stays on the plugin side: the adapter runs every
/// registered handler as an onion chain and returns the final body, so the
/// host never needs to understand plugin priority. Short-circuiting is a
/// plugin-chain concern too; from here it looks like a rewrite that happens
/// to equal the incoming value.
#[async_trait]
pub trait MiddlewarePort: Send + Sync {
    /// Run the chain for one envelope. `Ok` carries the (possibly rewritten)
    /// body — not the whole payload — so callers never parse envelope JSON.
    async fn apply(&self, envelope: MiddlewareEnvelope) -> Result<Value, MiddlewareError>;
}

/// Outcome of one injection point: the body to use and whether anything
/// changed. `applied` feeds the audit trail; callers that do not care ignore
/// it.
#[derive(Debug, Clone)]
pub struct MiddlewareRun {
    pub body: Value,
    pub applied: bool,
}

impl MiddlewareRun {
    /// The value passed through untouched (the fallback and no-port case).
    pub fn unchanged(body: Value) -> Self {
        Self {
            body,
            applied: false,
        }
    }
}

/// Process-wide port, installed once at bootstrap.
///
/// The plugin engine is assembled after the engines that consume this port
/// exist (a long-lived agent executor, a workflow coordinator built per
/// execution), so the port is installed here instead of being threaded
/// through every constructor. Same precedent as the process-wide compaction
/// limits: a process-wide install that explicit per-execution wiring may
/// override with [`MiddlewareChain::none`] or a specific port.
static PROCESS_PORT: RwLock<Option<Arc<dyn MiddlewarePort>>> = RwLock::new(None);

/// Install the process-wide port. Idempotent: a second install replaces the
/// first, which is what a plugin-engine reload needs.
pub fn install_process_port(port: Arc<dyn MiddlewarePort>) {
    match PROCESS_PORT.write() {
        Ok(mut slot) => *slot = Some(port),
        Err(error) => {
            tracing::warn!(error = %error, "middleware port install failed; keeping the previous port")
        }
    }
}

/// Remove the process-wide port. Engines assembled afterwards behave as if
/// no plugin were loaded.
pub fn clear_process_port() {
    match PROCESS_PORT.write() {
        Ok(mut slot) => *slot = None,
        Err(error) => tracing::warn!(error = %error, "middleware port clear failed"),
    }
}

/// The installed port, if any. Cloned out of the lock so the returned chain
/// never holds it across an await.
fn installed_port() -> Option<Arc<dyn MiddlewarePort>> {
    PROCESS_PORT.read().ok().and_then(|slot| slot.clone())
}

/// Host-side wrapper around an optional port.
///
/// Cheap to clone and cheap to call: with no port the whole mechanism is one
/// `Option` check, so wiring is safe to enable everywhere before any plugin
/// exists. Engines hold this instead of `Option<Arc<dyn MiddlewarePort>>` to
/// keep the fallback policy in exactly one place.
#[derive(Clone, Default)]
pub struct MiddlewareChain {
    port: Option<Arc<dyn MiddlewarePort>>,
}

impl MiddlewareChain {
    /// A chain with no port: every point returns its input unchanged.
    pub fn none() -> Self {
        Self { port: None }
    }

    /// The process-wide chain: the installed port when one exists, an empty
    /// chain otherwise. This is what engines use by default.
    pub fn installed() -> Self {
        Self {
            port: installed_port(),
        }
    }

    pub fn new(port: Arc<dyn MiddlewarePort>) -> Self {
        Self { port: Some(port) }
    }

    /// Whether any plugin can run. Callers use this to skip building
    /// payloads (serialization) on the hot path.
    pub fn is_empty(&self) -> bool {
        self.port.is_none()
    }

    /// Run one point with the shared fallback policy.
    ///
    /// Any failure keeps the original body, logs, and reports `applied =
    /// false`: a misbehaving plugin must not fail the engine, and must not be
    /// mistaken for a successful rewrite in the audit trail.
    pub async fn run(&self, envelope: MiddlewareEnvelope) -> MiddlewareRun {
        let Some(port) = &self.port else {
            return MiddlewareRun::unchanged(envelope.body);
        };
        let point = envelope.point.clone();
        let original = envelope.body.clone();
        match port.apply(envelope).await {
            Ok(body) => {
                let applied = body != original;
                if applied {
                    tracing::debug!(
                        point = point.as_str(),
                        "plugin middleware rewrote the payload"
                    );
                }
                MiddlewareRun { body, applied }
            }
            Err(error) => {
                tracing::warn!(
                    point = point.as_str(),
                    error = %error,
                    "plugin middleware failed; keeping the original payload"
                );
                MiddlewareRun::unchanged(original)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Rewrite(Value);

    #[async_trait]
    impl MiddlewarePort for Rewrite {
        async fn apply(&self, _envelope: MiddlewareEnvelope) -> Result<Value, MiddlewareError> {
            Ok(self.0.clone())
        }
    }

    struct Failing;

    #[async_trait]
    impl MiddlewarePort for Failing {
        async fn apply(&self, envelope: MiddlewareEnvelope) -> Result<Value, MiddlewareError> {
            Err(MiddlewareError::failed(&envelope.point, "boom"))
        }
    }

    fn envelope(body: Value) -> MiddlewareEnvelope {
        MiddlewareEnvelope::new(
            MiddlewarePhase::BeforeToolExecution,
            MiddlewarePurpose::AgentIteration,
            body,
        )
    }

    #[tokio::test]
    async fn empty_chain_returns_the_input_untouched() {
        let chain = MiddlewareChain::none();
        assert!(chain.is_empty());
        let run = chain.run(envelope(json!({"a": 1}))).await;
        assert_eq!(run.body, json!({"a": 1}));
        assert!(!run.applied);
    }

    #[tokio::test]
    async fn rewrite_is_reported_as_applied() {
        let chain = MiddlewareChain::new(Arc::new(Rewrite(json!({"a": 2}))));
        let run = chain.run(envelope(json!({"a": 1}))).await;
        assert_eq!(run.body, json!({"a": 2}));
        assert!(run.applied);
    }

    #[tokio::test]
    async fn identical_body_is_not_reported_as_applied() {
        let chain = MiddlewareChain::new(Arc::new(Rewrite(json!({"a": 1}))));
        let run = chain.run(envelope(json!({"a": 1}))).await;
        assert!(!run.applied);
    }

    #[tokio::test]
    async fn port_failure_falls_back_to_the_original_body() {
        let chain = MiddlewareChain::new(Arc::new(Failing));
        let run = chain.run(envelope(json!({"a": 1}))).await;
        assert_eq!(run.body, json!({"a": 1}));
        assert!(!run.applied);
    }

    #[test]
    fn payload_carries_metadata_and_body() {
        let payload = envelope(json!({"x": true})).with_attempt(3).to_payload();
        assert_eq!(payload[FIELD_POINT], json!("before-tool-execution"));
        assert_eq!(payload[FIELD_PURPOSE], json!("agent_iteration"));
        assert_eq!(payload[FIELD_ATTEMPT], json!(3));
        assert_eq!(payload[FIELD_BODY], json!({"x": true}));
    }

    #[test]
    fn purpose_strings_are_stable() {
        assert_eq!(
            MiddlewarePurpose::AgentIteration.as_str(),
            "agent_iteration"
        );
        assert_eq!(
            MiddlewarePurpose::ReadonlyToolRound.as_str(),
            "readonly_tool_round"
        );
        assert_eq!(MiddlewarePurpose::WorkflowNode.as_str(), "workflow_node");
    }
}
