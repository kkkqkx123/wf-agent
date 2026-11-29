//! Chat session hook fires.
//!
//! The session chain has no hook configuration of its own: the four chat
//! points are fired with an empty static definition list, so only handlers
//! registered dynamically (plugin `hook-handler` contributions) are notified.
//! This module is the single emitter for those points, so the turn driver,
//! the title reader and the recap reader cannot drift apart in what they send.

use std::collections::HashMap;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use wf_execution_shared::hooks::{fire, FireSummary, HookContext, HookHandlerRegistry};
use wf_types::Id;

use crate::infra::context::ApiContext;

/// Fire one chat hook point and return the aggregated outcome.
///
/// Failures inside handlers never propagate: a point that cannot be notified
/// behaves like a point nobody subscribed to, which keeps a misbehaving plugin
/// from blocking a user turn.
pub async fn fire_chat_hook(
    ctx: &ApiContext,
    execution_id: &str,
    hook_type: &str,
    data: HashMap<String, Value>,
    cancel: &CancellationToken,
) -> FireSummary {
    let fallback = HookHandlerRegistry::fallback();
    let registry = ctx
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
        Some(ctx.event_bus.as_ref()),
    )
    .await
}

/// Denial reason of a gate fire, `None` when the step may proceed.
pub fn gate_denial(summary: &FireSummary) -> Option<&str> {
    summary.vetoed_reason()
}
