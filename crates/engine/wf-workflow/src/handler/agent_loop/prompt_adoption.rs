//! Task-boundary prompt adoption for `AGENT_LOOP` nodes.
//!
//! The first node of an execution that renders a given agent
//! configuration freezes the effective header in the execution
//! variables; later nodes in the same execution reuse the frozen
//! text, so a template or rule change mid-workflow never takes
//! effect until the whole execution stops. When the frozen candidate
//! differs from the header a carried conversation was produced
//! under, the node-configured boundary policy decides: adopt now,
//! keep the active header, or block on a user decision.
//!
//! The blocking decision goes through the injected prompt update
//! handler when one is installed (the host's persisted interaction
//! flow, shared with the direct path). Without a handler the engine
//! falls back to publishing the request on the event bus and waiting
//! on the interaction registry; without an event bus it defers to
//! the snapshot.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::Value;
use wf_execution_shared::agent_prompt::{
    detect_prompt_update_with_source, parse_prompt_update_decision, prompt_update_prompt_text,
    register_prompt_update, stable_header_text, HeaderAdoption, PromptCandidateSource,
    PromptUpdateKind, PromptUpdateProposal, PromptUpdateRequest,
};
use wf_execution_shared::context::NodeExecutionContext;
use wf_types::config::prompt_update::PromptUpdatePolicy;
use wf_types::events::{BaseEvent, EventType};

/// Internal variable prefix for frozen per-execution headers.
const FROZEN_HEADER_PREFIX: &str = "__prompt_header__";

/// Execution-scoped cache key for one agent configuration render.
pub(crate) fn frozen_header_key(source_fingerprint: &str) -> String {
    format!("{FROZEN_HEADER_PREFIX}{source_fingerprint}")
}

/// Boundary policy declared on the node (`prompt_update_policy`).
/// Absent keeps the historical auto-apply; unknown values warn and
/// fall back to auto-apply rather than failing the node.
pub(crate) fn node_policy(ctx: &NodeExecutionContext) -> PromptUpdatePolicy {
    let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
    match config
        .get("prompt_update_policy")
        .and_then(|value| value.as_str())
    {
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "snapshot" => PromptUpdatePolicy::Snapshot,
            "ask" => PromptUpdatePolicy::Ask,
            "auto" => PromptUpdatePolicy::Auto,
            other => {
                tracing::warn!(
                    node_id = %ctx.node_id,
                    policy = other,
                    "unknown prompt_update_policy on agent loop node; falling back to auto"
                );
                PromptUpdatePolicy::Auto
            }
        },
        None => PromptUpdatePolicy::Auto,
    }
}

/// Optional ask wait bound in milliseconds from the node config
/// (`prompt_update_ask_timeout_ms`). Absent or zero waits unbounded.
fn node_ask_timeout_ms(ctx: &NodeExecutionContext) -> Option<u64> {
    let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
    config
        .get("prompt_update_ask_timeout_ms")
        .and_then(|value| value.as_u64())
        .filter(|ms| *ms > 0)
}

/// Resolve the effective stable header for this node execution, the
/// adoption decision to apply it with, and whether an existing
/// header is being replaced or removed by this decision (the
/// pre-adopt compression trigger).
///
/// Cache hit: the execution already froze a header for this source;
/// the assembled candidate is replaced by the frozen text so every
/// node in the execution renders under identical instructions. A
/// frozen removal (`Null` marker) replays as `RemoveActive` so the
/// whole execution agrees the header is gone.
/// Cache miss: the candidate stands against the header carried in
/// `conversation` (if any) and the boundary policy decides. The
/// effective header is frozen either way.
pub(crate) async fn resolve_header_adoption(
    ctx: &NodeExecutionContext,
    source_fingerprint: &str,
    candidate: Option<String>,
    source: PromptCandidateSource,
    conversation: &[wf_types::message::Message],
) -> (Option<String>, HeaderAdoption, bool) {
    let cache_key = frozen_header_key(&wf_execution_shared::agent_prompt::prompt_header_hash(
        source_fingerprint,
    ));
    match ctx.variables.get(&cache_key).map(|v| v.clone()) {
        Some(Value::String(frozen)) => (Some(frozen), HeaderAdoption::Adopt, false),
        Some(Value::Null) => (None, HeaderAdoption::RemoveActive, false),
        _ => resolve_uncached_header(ctx, &cache_key, candidate, source, conversation).await,
    }
}

async fn resolve_uncached_header(
    ctx: &NodeExecutionContext,
    cache_key: &str,
    candidate: Option<String>,
    source: PromptCandidateSource,
    conversation: &[wf_types::message::Message],
) -> (Option<String>, HeaderAdoption, bool) {
    let active = stable_header_text(conversation);
    let proposal =
        detect_prompt_update_with_source(active.as_deref(), candidate.as_deref(), source);
    let Some(proposal) = proposal else {
        // Nothing to decide: identical renders, a first assembly, or
        // a candidate whose absence is a render failure / no opinion
        // rather than a deletion. Freeze a rendered candidate so
        // later nodes reuse it; an absent candidate freezes nothing,
        // letting a later node render afresh.
        if let Some(candidate) = candidate {
            ctx.set_internal_variable(cache_key, Value::String(candidate.clone()));
            return (Some(candidate), HeaderAdoption::Adopt, false);
        }
        if source == PromptCandidateSource::RenderFailed {
            tracing::warn!(
                node_id = %ctx.node_id,
                "system prompt template failed to render; keeping any carried header for this execution"
            );
        }
        return (None, HeaderAdoption::Adopt, false);
    };

    let active_text = active.clone().unwrap_or_default();
    let candidate_text = candidate.clone().unwrap_or_default();
    match node_policy(ctx) {
        PromptUpdatePolicy::Auto => apply_adopted(ctx, cache_key, &proposal, &candidate),
        PromptUpdatePolicy::Snapshot => keep_active(ctx, cache_key, &active_text, &candidate),
        PromptUpdatePolicy::Ask => {
            let decision = ask_user(ctx, &proposal, &active_text, &candidate_text).await;
            match decision {
                HeaderAdoption::Adopt => apply_adopted(ctx, cache_key, &proposal, &candidate),
                _ => keep_active(ctx, cache_key, &active_text, &candidate),
            }
        }
    }
}

/// Freeze and return the outcome of an adoption: the candidate for a
/// replacement, the removal marker for a removal. The third element
/// marks that an existing header is replaced or removed here, which
/// triggers pre-adopt compression at the call site.
fn apply_adopted(
    ctx: &NodeExecutionContext,
    cache_key: &str,
    proposal: &PromptUpdateProposal,
    candidate: &Option<String>,
) -> (Option<String>, HeaderAdoption, bool) {
    match proposal.kind {
        PromptUpdateKind::Replacement => {
            let candidate = candidate
                .clone()
                .expect("replacement proposal has a candidate");
            ctx.set_internal_variable(cache_key, Value::String(candidate.clone()));
            (Some(candidate), HeaderAdoption::Adopt, true)
        }
        PromptUpdateKind::Removal => {
            ctx.set_internal_variable(cache_key, Value::Null);
            (None, HeaderAdoption::RemoveActive, true)
        }
    }
}

/// Freeze and return the outcome of keeping the active header: the
/// active text when one exists, otherwise the candidate (first
/// assembly defines the prompt).
fn keep_active(
    ctx: &NodeExecutionContext,
    cache_key: &str,
    active_text: &str,
    candidate: &Option<String>,
) -> (Option<String>, HeaderAdoption, bool) {
    let kept = if candidate.as_deref() == Some(active_text) || active_text.is_empty() {
        candidate.clone().unwrap_or_else(|| active_text.to_string())
    } else {
        active_text.to_string()
    };
    let adoption = if active_text.is_empty() {
        HeaderAdoption::Adopt
    } else {
        HeaderAdoption::KeepActive
    };
    ctx.set_internal_variable(cache_key, Value::String(kept.clone()));
    (Some(kept), adoption, false)
}

/// Block on a user decision for one detected prompt change. The
/// injected host handler owns presentation, persistence and the wait
/// bound (a node-level timeout override wins over the host default);
/// without a handler the request is published on the event bus and
/// awaited through the interaction registry, and without an event
/// bus the ask defers to the snapshot immediately.
async fn ask_user(
    ctx: &NodeExecutionContext,
    proposal: &PromptUpdateProposal,
    active_text: &str,
    candidate_text: &str,
) -> HeaderAdoption {
    if let Some(handler) = ctx.prompt_update_handler.as_ref() {
        let request = PromptUpdateRequest {
            execution_id: ctx.execution_id.to_string(),
            session_key: format!("execution:{}", ctx.execution_id),
            proposal: proposal.clone(),
            active_text: active_text.to_string(),
            candidate_text: candidate_text.to_string(),
            timeout_ms: node_ask_timeout_ms(ctx),
        };
        return handler.decide(&request).await;
    }
    let Some(bus) = ctx.event_bus.as_ref() else {
        tracing::debug!(
            execution_id = %ctx.execution_id,
            node_id = %ctx.node_id,
            "prompt update ask has no event bus; deferring to snapshot"
        );
        return HeaderAdoption::KeepActive;
    };
    let (interaction_id, wait) = register_prompt_update();
    let mut metadata: HashMap<String, Value> = HashMap::from([
        (
            "interaction_id".to_string(),
            Value::String(interaction_id.clone()),
        ),
        (
            "kind".to_string(),
            Value::String("prompt_update".to_string()),
        ),
        ("node_id".to_string(), Value::String(ctx.node_id.clone())),
        (
            "prompt".to_string(),
            Value::String(prompt_update_prompt_text(proposal)),
        ),
        (
            "active_hash".to_string(),
            Value::String(proposal.active_hash.clone()),
        ),
        (
            "candidate_hash".to_string(),
            Value::String(proposal.candidate_hash.clone()),
        ),
        (
            "added_lines".to_string(),
            serde_json::json!(proposal.added_lines),
        ),
        (
            "removed_lines".to_string(),
            serde_json::json!(proposal.removed_lines),
        ),
        (
            "active_chars".to_string(),
            serde_json::json!(proposal.active_chars),
        ),
        (
            "candidate_chars".to_string(),
            serde_json::json!(proposal.candidate_chars),
        ),
    ]);
    if let Some(timeout_ms) = node_ask_timeout_ms(ctx) {
        metadata.insert("timeout_ms".to_string(), Value::Number(timeout_ms.into()));
    }
    let _ = bus.publish_logged(
        BaseEvent {
            id: wf_types::Id::new(),
            r#type: EventType::FollowupQuestionRequested,
            timestamp: wf_common::now(),
            workflow_id: Some(ctx.execution_id.clone()),
            execution_id: Some(ctx.execution_id.clone()),
            agent_loop_id: None,
            event_name: Some("prompt_update_requested".to_string()),
            metadata: Some(metadata),
        },
        &format!(
            "workflow={} prompt_update={interaction_id}",
            ctx.execution_id
        ),
    );
    let response = match node_ask_timeout_ms(ctx) {
        Some(timeout_ms) => tokio::time::timeout(Duration::from_millis(timeout_ms), wait).await,
        None => Ok(wait.await),
    };
    match response {
        Ok(Ok(value)) => parse_prompt_update_decision(&value),
        _ => HeaderAdoption::KeepActive,
    }
}

/// Compress the carried history before an adopted header lands, when
/// the host configuration enables it and the history is long enough
/// to be worth a summary call. The gateway and profile come from the
/// node handler context; failures keep the full history (compression
/// never blocks adoption).
pub(crate) async fn compress_if_adopted(
    ctx: &NodeExecutionContext,
    gateway: &wf_llm::LlmGateway,
    profile_id: &str,
    conversation: &mut Vec<wf_types::message::Message>,
) {
    let Some(config) = ctx.prompt_update_config.as_ref() else {
        return;
    };
    if !config.compress_before_adopt_enabled() {
        return;
    }
    if wf_execution_shared::agent_prompt::history_message_count(conversation)
        < config.resolved_compress_min_history_messages()
    {
        return;
    }
    let limits =
        wf_execution_shared::resolve_effective_compaction_limits(ctx.compaction_limits.clone());
    let keep_tail = limits
        .recent_raw_turns
        .unwrap_or(wf_execution_shared::RECENT_RAW_TURNS_DEFAULT);
    wf_execution_shared::agent_prompt::compress_history_before_adopt(
        gateway,
        profile_id,
        conversation,
        keep_tail,
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use wf_execution_shared::agent_prompt::PromptUpdateHandler;
    use wf_types::message::{Message, MessageRole};
    use wf_types::node::StaticNodeType;
    use wf_types::Id;

    struct StubHandler {
        decision: HeaderAdoption,
        calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl PromptUpdateHandler for StubHandler {
        async fn decide(&self, _request: &PromptUpdateRequest) -> HeaderAdoption {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.decision
        }
    }

    fn context_with_handler(
        handler: HeaderAdoption,
        calls: Arc<AtomicUsize>,
    ) -> NodeExecutionContext {
        let mut ctx = NodeExecutionContext::new(
            Id::from("exec-test"),
            "node-1".to_string(),
            StaticNodeType::AgentLoop,
            Value::Null,
            Arc::new(dashmap::DashMap::new()),
        );
        ctx = ctx.with_node_config(serde_json::json!({"prompt_update_policy": "ask"}));
        ctx.prompt_update_handler = Some(Arc::new(StubHandler {
            decision: handler,
            calls,
        }));
        ctx
    }

    fn conversation_with_header(text: &str) -> Vec<Message> {
        vec![
            Message::system_text(text.to_string()),
            Message {
                id: Id::new(),
                role: MessageRole::User,
                content: wf_types::message::MessageContentValue::Text("task".to_string()),
                timestamp: wf_common::now(),
                tool_call_id: None,
                tool_name: None,
                tool_calls: None,
                thinking: None,
                thinking_signature: None,
                metadata: None,
            },
        ]
    }

    #[tokio::test]
    async fn handler_approval_freezes_candidate_for_the_execution() {
        let calls = Arc::new(AtomicUsize::new(0));
        let ctx = context_with_handler(HeaderAdoption::Adopt, calls.clone());
        let conversation = conversation_with_header("old header");

        let (effective, adoption, replaced) = resolve_header_adoption(
            &ctx,
            "source-a",
            Some("new header".to_string()),
            PromptCandidateSource::Present,
            &conversation,
        )
        .await;
        assert_eq!(effective.as_deref(), Some("new header"));
        assert_eq!(adoption, HeaderAdoption::Adopt);
        assert!(replaced);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // A later node in the same execution reuses the frozen text
        // even when its own render differs, without asking again.
        let (effective, adoption, replaced) = resolve_header_adoption(
            &ctx,
            "source-a",
            Some("another render".to_string()),
            PromptCandidateSource::Present,
            &conversation,
        )
        .await;
        assert_eq!(effective.as_deref(), Some("new header"));
        assert_eq!(adoption, HeaderAdoption::Adopt);
        assert!(!replaced);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn handler_deferral_keeps_active_header_frozen() {
        let calls = Arc::new(AtomicUsize::new(0));
        let ctx = context_with_handler(HeaderAdoption::KeepActive, calls);
        let conversation = conversation_with_header("old header");

        let (effective, adoption, replaced) = resolve_header_adoption(
            &ctx,
            "source-b",
            Some("new header".to_string()),
            PromptCandidateSource::Present,
            &conversation,
        )
        .await;
        assert_eq!(effective.as_deref(), Some("old header"));
        assert_eq!(adoption, HeaderAdoption::KeepActive);
        assert!(!replaced);
    }

    #[tokio::test]
    async fn missing_template_removal_freezes_as_marker() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut ctx = context_with_handler(HeaderAdoption::Adopt, calls);
        ctx = ctx.with_node_config(serde_json::json!({"prompt_update_policy": "auto"}));
        let conversation = conversation_with_header("old header");

        let (effective, adoption, replaced) = resolve_header_adoption(
            &ctx,
            "source-c",
            None,
            PromptCandidateSource::MissingTemplate,
            &conversation,
        )
        .await;
        assert_eq!(effective, None);
        assert_eq!(adoption, HeaderAdoption::RemoveActive);
        assert!(replaced);

        // The frozen marker replays for later nodes with any render.
        let (effective, adoption, _) = resolve_header_adoption(
            &ctx,
            "source-c",
            Some("resurrected".to_string()),
            PromptCandidateSource::Present,
            &conversation,
        )
        .await;
        assert_eq!(effective, None);
        assert_eq!(adoption, HeaderAdoption::RemoveActive);
    }
}
