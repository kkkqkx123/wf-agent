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
use wf_types::Id;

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
        let registry = self
            .hook_handler_registry
            .as_deref()
            .unwrap_or(fallback);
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
