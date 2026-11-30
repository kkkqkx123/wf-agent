//! Chat host capabilities: hook firing and input validation.
//!
//! Chat has no static hook definitions, so only dynamically registered
//! handlers are notified. Keeping the emitter in the chat engine makes the
//! turn driver, title reader and recap reader share one contract.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use wf_core::EventBus;
use wf_execution_shared::hooks::{fire, FireSummary, HookContext, HookHandlerRegistry};
use wf_execution_shared::middleware::MiddlewareChain;
use wf_types::{Id, ReplyState};

/// Authoritative payload keys for the chat hook family.
///
/// Every chat entry builds its hook data through the constructors below, so
/// dynamic handlers see one vocabulary across the linear chain and the
/// conversation tree.
pub const KEY_SESSION_ID: &str = "session_id";
pub const KEY_PROFILE_ID: &str = "profile_id";
pub const KEY_TURN_ID: &str = "turn_id";
pub const KEY_NODE_ID: &str = "node_id";
pub const KEY_MESSAGE_CHARS: &str = "message_chars";
pub const KEY_IMAGE_COUNT: &str = "image_count";
pub const KEY_STATE: &str = "state";
pub const KEY_ANSWER_CHARS: &str = "answer_chars";
pub const KEY_HISTORY_LEN: &str = "history_len";

/// Capabilities the host must provide to drive one chat capability.
///
/// The handles are borrowed from the application composition root; nothing
/// here owns application state.
pub struct ChatHost {
    pub hook_handler_registry: Option<Arc<HookHandlerRegistry>>,
    pub event_bus: Arc<EventBus>,
    pub middleware_chain: MiddlewareChain,
}

impl ChatHost {
    pub fn new(
        hook_handler_registry: Option<Arc<HookHandlerRegistry>>,
        event_bus: Arc<EventBus>,
        middleware_chain: MiddlewareChain,
    ) -> Self {
        Self {
            hook_handler_registry,
            event_bus,
            middleware_chain,
        }
    }

    /// Shared middleware chain driving chat shaping. All chat entries read
    /// the chain through the host so a new entry cannot bypass shaping or
    /// diverge to a different chain source.
    pub fn middleware_chain(&self) -> MiddlewareChain {
        self.middleware_chain.clone()
    }

    /// Validate one chat turn through the host facade. Delegates to the
    /// shared input gate so every entry reports the same reason.
    pub fn validate(
        &self,
        text: &str,
        images: &[wf_types::message::UserImageInput],
    ) -> Option<String> {
        validate_chat_input(text, images)
    }

    /// Fire one chat hook point and return the aggregated outcome.
    ///
    /// Handler failures never propagate: a point nobody subscribed to and a
    /// point whose handler failed are both non-blocking for a user turn.
    pub async fn fire_hook(
        &self,
        execution_id: &str,
        hook_type: &str,
        data: HashMap<String, Value>,
        cancel: &CancellationToken,
    ) -> FireSummary {
        let fallback = HookHandlerRegistry::fallback();
        let registry = self.hook_handler_registry.as_deref().unwrap_or(fallback);
        let context = HookContext::new(
            Id::from(execution_id.to_string()),
            hook_type.to_string(),
            data,
            cancel.clone(),
        );
        fire(
            registry,
            &[],
            hook_type,
            &context,
            Some(self.event_bus.as_ref()),
        )
        .await
    }
}

/// Denial reason of a gate fire, `None` when the step may proceed.
pub fn gate_denial(summary: &FireSummary) -> Option<&str> {
    summary.vetoed_reason()
}

/// Payload of `BEFORE_CHAT_TURN`.
///
/// The linear and tree entries share these keys. A dynamic handler must not
/// depend on fields unique to one entry.
pub fn before_turn_data(session_id: &str, text: &str, images: usize) -> HashMap<String, Value> {
    HashMap::from([
        (
            KEY_SESSION_ID.to_string(),
            Value::String(session_id.to_string()),
        ),
        (
            KEY_MESSAGE_CHARS.to_string(),
            Value::from(text.chars().count()),
        ),
        (KEY_IMAGE_COUNT.to_string(), Value::from(images)),
    ])
}

/// Hook vocabulary for one terminal turn state.
///
/// `ReplyState` is a tree document field; hooks use execution-facing names so
/// the linear chain and the tree chain publish the same values.
pub fn turn_state(state: ReplyState) -> &'static str {
    match state {
        ReplyState::Pending => "pending",
        ReplyState::Kept => "completed",
        ReplyState::Discarded => "discarded",
        ReplyState::Interrupted => "cancelled",
        ReplyState::Failed => "failed",
    }
}

/// Payload of `AFTER_CHAT_TURN`.
///
/// Tree turns identify the turn and node; the linear chain has neither, so it
/// passes `None` and leaves those keys absent.
pub fn after_turn_data(
    session_id: &str,
    turn_id: Option<&str>,
    node_id: Option<&str>,
    state: &str,
    answer_chars: usize,
) -> HashMap<String, Value> {
    let mut data = HashMap::from([
        (
            KEY_SESSION_ID.to_string(),
            Value::String(session_id.to_string()),
        ),
        (KEY_STATE.to_string(), Value::String(state.to_string())),
        (KEY_ANSWER_CHARS.to_string(), Value::from(answer_chars)),
    ]);
    if let Some(turn_id) = turn_id {
        data.insert(KEY_TURN_ID.to_string(), Value::String(turn_id.to_string()));
    }
    if let Some(node_id) = node_id {
        data.insert(KEY_NODE_ID.to_string(), Value::String(node_id.to_string()));
    }
    data
}

/// Payload shared by the title and recap generation gates.
pub fn generation_data(
    session_id: &str,
    profile_id: &str,
    history_len: usize,
) -> HashMap<String, Value> {
    HashMap::from([
        (
            KEY_SESSION_ID.to_string(),
            Value::String(session_id.to_string()),
        ),
        (
            KEY_PROFILE_ID.to_string(),
            Value::String(profile_id.to_string()),
        ),
        (KEY_HISTORY_LEN.to_string(), Value::from(history_len)),
    ])
}

/// Validate the text / image pair of one chat turn.
///
/// Returns the reason a turn cannot be sent, or `None` when it is valid.
pub fn validate_chat_input(
    text: &str,
    images: &[wf_types::message::UserImageInput],
) -> Option<String> {
    if let Err(reason) = wf_types::message::validate_user_images(images) {
        return Some(format!("chat turn carries invalid images: {reason}"));
    }
    if text.is_empty() && images.is_empty() {
        return Some("chat turn requires a message".to_string());
    }
    None
}
