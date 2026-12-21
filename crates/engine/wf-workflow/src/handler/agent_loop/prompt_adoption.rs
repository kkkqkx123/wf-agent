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
    detect_prompt_update_detailed, parse_prompt_update_decision, prompt_update_prompt_text,
    register_prompt_update, stable_header_provenance, stable_header_sections, stable_header_text,
    HeaderAdoption, PromptCandidateSource, PromptProvenance, PromptUpdateKind,
    PromptUpdateProposal, PromptUpdateRequest,
};
use wf_execution_shared::context::NodeExecutionContext;
use wf_types::config::prompt_update::PromptUpdatePolicy;
use wf_types::events::{BaseEvent, EventType};

/// Internal variable prefix for frozen per-execution headers.
const FROZEN_HEADER_PREFIX: &str = "__prompt_header__";

/// Recursively sort object keys so serialization is independent of
/// HashMap iteration order (serde_json preserves insertion order
/// in this workspace, so the sort must be explicit).
fn canonicalize_value(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map
                .into_iter()
                .map(|(key, item)| (key, canonicalize_value(item)))
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(entries.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonicalize_value).collect()),
        other => other,
    }
}

/// Canonical freeze identity for one agent configuration render.
/// Object keys (including HashMap-backed config fields) serialize
/// in sorted order through the explicit canonicalization, so the
/// same logical configuration always hashes to the same key; the
/// workdir and tool pool ride along because the rendered header
/// depends on them (environment section, project instructions,
/// enrichment).
pub(crate) fn canonical_source_fingerprint(
    agent_config: Option<&wf_types::agent::AgentConfig>,
    workdir: Option<&str>,
    available_unset: bool,
    available: &[String],
    initial: &[String],
    discoverable: &[String],
    hidden: &[String],
) -> String {
    // Only the prompt-relevant config subset participates: unrelated
    // fields (iteration limits, token budgets, hooks) must not bust
    // the execution freeze or force a second boundary decision.
    let prompt_subset = agent_config.map(|config| {
        serde_json::json!({
            "system_prompt": config.system_prompt,
            "system_prompt_template_id": config.system_prompt_template_id,
            "system_prompt_template_variables": config.system_prompt_template_variables,
            "dynamic_context": config.dynamic_context,
        })
    });
    let value = serde_json::json!({
        "agent_config": prompt_subset.unwrap_or(Value::Null),
        "workdir": workdir,
        "available_unset": available_unset,
        "available": available,
        "initial": initial,
        "discoverable": discoverable,
        "hidden": hidden,
    });
    serde_json::to_string(&canonicalize_value(value)).unwrap_or_default()
}

/// Execution-scoped cache key for one agent configuration render.
pub(crate) fn frozen_header_key(source_fingerprint: &str) -> String {
    format!("{FROZEN_HEADER_PREFIX}{source_fingerprint}")
}

/// Boundary policy declared on the node (`prompt_update_policy`).
/// Absent follows the host-resolved policy (Ask by default);
/// unknown values warn and fall back to snapshot (keep the active
/// header) rather than silently adopting under a misspelled policy.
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
                    "unknown prompt_update_policy on agent loop node; falling back to snapshot"
                );
                PromptUpdatePolicy::Snapshot
            }
        },
        None => ctx
            .prompt_update_config
            .as_ref()
            .map(|config| config.resolved_policy())
            .unwrap_or_default(),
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
    candidate_sections: &HashMap<String, String>,
    candidate_provenance: &PromptProvenance,
    conversation: &[wf_types::message::Message],
) -> (
    Option<String>,
    HeaderAdoption,
    bool,
    HashMap<String, String>,
    PromptProvenance,
) {
    let cache_key = frozen_header_key(&wf_execution_shared::agent_prompt::prompt_header_hash(
        source_fingerprint,
    ));
    let active_header = wf_execution_shared::agent_prompt::stable_header_text(conversation);
    match ctx.variables.get(&cache_key).map(|v| v.clone()) {
        Some(Value::String(frozen)) => {
            // The execution-level freeze stays authoritative, but a carried
            // conversation with a different header still counts as a
            // replacement so pre-adopt compression and the boundary note
            // match the first-decision path.
            let replaced = active_header
                .as_deref()
                .is_some_and(|existing| existing != frozen);
            (
                Some(frozen),
                HeaderAdoption::Adopt,
                replaced,
                frozen_sections(ctx, &cache_key),
                frozen_provenance(ctx, &cache_key),
            )
        }
        Some(Value::Null) => (
            None,
            HeaderAdoption::RemoveActive,
            active_header.is_some(),
            HashMap::new(),
            PromptProvenance::default(),
        ),
        _ => {
            resolve_uncached_header(
                ctx,
                &cache_key,
                candidate,
                source,
                candidate_sections,
                candidate_provenance,
                conversation,
            )
            .await
        }
    }
}

fn frozen_sections_key(cache_key: &str) -> String {
    format!("{cache_key}:sections")
}

fn freeze_sections(
    ctx: &NodeExecutionContext,
    cache_key: &str,
    sections: &HashMap<String, String>,
) {
    let object = sections
        .iter()
        .map(|(key, value)| (key.clone(), Value::String(value.clone())))
        .collect();
    ctx.set_internal_variable(frozen_sections_key(cache_key), Value::Object(object));
}

fn frozen_sections(ctx: &NodeExecutionContext, cache_key: &str) -> HashMap<String, String> {
    let Some(object) = ctx
        .variables
        .get(&frozen_sections_key(cache_key))
        .and_then(|v| v.clone().as_object().cloned())
    else {
        return HashMap::new();
    };
    object
        .iter()
        .filter_map(|(k, v)| v.as_str().map(|text| (k.clone(), text.to_string())))
        .collect()
}

fn frozen_provenance_key(cache_key: &str) -> String {
    format!("{cache_key}:provenance")
}

fn frozen_provenance(ctx: &NodeExecutionContext, cache_key: &str) -> PromptProvenance {
    let Some(object) = ctx
        .variables
        .get(&frozen_provenance_key(cache_key))
        .and_then(|v| v.clone().as_object().cloned())
    else {
        return PromptProvenance::default();
    };
    provenance_from_object(&object)
}

fn provenance_from_object(object: &serde_json::Map<String, Value>) -> PromptProvenance {
    PromptProvenance::from_metadata_value(&Value::Object(object.clone()))
}

/// A frozen header found before assembly: the caller skips stable
/// rendering entirely and feeds these values back through
/// [`resolve_header_adoption`], whose cache-hit branch replays them.
pub(crate) struct FrozenHit {
    /// Frozen header text; `None` marks a frozen removal.
    pub header: Option<String>,
    pub sections: HashMap<String, String>,
    pub provenance: PromptProvenance,
}

/// Look up the execution freeze for a source fingerprint without
/// rendering anything. `None` means no freeze exists yet.
pub(crate) fn frozen_header_hit(
    ctx: &NodeExecutionContext,
    source_fingerprint: &str,
) -> Option<FrozenHit> {
    let cache_key = frozen_header_key(&wf_execution_shared::agent_prompt::prompt_header_hash(
        source_fingerprint,
    ));
    match ctx.variables.get(&cache_key).map(|v| v.clone()) {
        Some(Value::String(frozen)) => Some(FrozenHit {
            header: Some(frozen),
            sections: frozen_sections(ctx, &cache_key),
            provenance: frozen_provenance(ctx, &cache_key),
        }),
        Some(Value::Null) => Some(FrozenHit {
            header: None,
            sections: HashMap::new(),
            provenance: PromptProvenance::default(),
        }),
        _ => None,
    }
}

fn freeze_header(
    ctx: &NodeExecutionContext,
    cache_key: &str,
    text: &str,
    sections: &HashMap<String, String>,
    provenance: &PromptProvenance,
) {
    ctx.set_internal_variable(cache_key, Value::String(text.to_string()));
    freeze_sections(ctx, cache_key, sections);
    ctx.set_internal_variable(
        frozen_provenance_key(cache_key),
        provenance.to_metadata_value(),
    );
}

async fn resolve_uncached_header(
    ctx: &NodeExecutionContext,
    cache_key: &str,
    candidate: Option<String>,
    source: PromptCandidateSource,
    candidate_sections: &HashMap<String, String>,
    candidate_provenance: &PromptProvenance,
    conversation: &[wf_types::message::Message],
) -> (
    Option<String>,
    HeaderAdoption,
    bool,
    HashMap<String, String>,
    PromptProvenance,
) {
    let active = stable_header_text(conversation);
    let active_sections = stable_header_sections(conversation);
    let active_provenance = stable_header_provenance(conversation);
    let proposal = detect_prompt_update_detailed(
        active.as_deref(),
        &active_sections,
        candidate.as_deref(),
        candidate_sections,
        source,
    );
    let Some(mut proposal) = proposal else {
        // Nothing to decide: identical renders, a first assembly, or
        // a candidate whose absence is a render failure / no opinion
        // rather than a deletion. Freeze a rendered candidate so
        // later nodes reuse it. On a render failure with a carried
        // header, freeze that header instead, so a later node whose
        // render recovers does not flip this execution mid-flight.
        if let Some(candidate) = candidate {
            freeze_header(
                ctx,
                cache_key,
                &candidate,
                candidate_sections,
                candidate_provenance,
            );
            return (
                Some(candidate),
                HeaderAdoption::Adopt,
                false,
                candidate_sections.clone(),
                candidate_provenance.clone(),
            );
        }
        if source == PromptCandidateSource::RenderFailed {
            tracing::warn!(
                node_id = %ctx.node_id,
                "system prompt template failed to render; keeping any carried header for this execution"
            );
            if let Some(active_text) = &active {
                freeze_header(
                    ctx,
                    cache_key,
                    active_text,
                    &active_sections,
                    &active_provenance,
                );
                return (
                    Some(active_text.clone()),
                    HeaderAdoption::Adopt,
                    false,
                    active_sections,
                    active_provenance,
                );
            }
        }
        return (
            None,
            HeaderAdoption::Adopt,
            false,
            HashMap::new(),
            candidate_provenance.clone(),
        );
    };
    proposal.record_provenance(candidate_provenance);

    let active_text = active.clone().unwrap_or_default();
    let candidate_text = candidate.clone().unwrap_or_default();
    if proposal.cosmetic_only {
        // Whitespace/path-only differences carry no instruction
        // change: sync the new bytes without asking and without
        // triggering pre-adopt compression, under every policy.
        let (header, adoption, _, sections, provenance) = apply_adopted_full(
            ctx,
            cache_key,
            &proposal,
            &candidate,
            candidate_sections,
            candidate_provenance,
        );
        return (header, adoption, false, sections, provenance);
    }
    match node_policy(ctx) {
        PromptUpdatePolicy::Auto => apply_adopted_full(
            ctx,
            cache_key,
            &proposal,
            &candidate,
            candidate_sections,
            candidate_provenance,
        ),
        PromptUpdatePolicy::Snapshot => {
            tracing::info!(
                node_id = %ctx.node_id,
                active_hash = %proposal.active_hash,
                candidate_hash = %proposal.candidate_hash,
                source_kind = %proposal.source_kind,
                changed_sections = ?proposal.changed_sections,
                "prompt update kept by snapshot policy at the task boundary"
            );
            keep_active(
                ctx,
                cache_key,
                &active_text,
                &candidate,
                candidate_sections,
                candidate_provenance,
                &active_sections,
                &active_provenance,
            )
        }
        PromptUpdatePolicy::Ask => {
            let decision = ask_user(ctx, &proposal, &active_text, &candidate_text).await;
            match decision {
                HeaderAdoption::Adopt => apply_adopted_full(
                    ctx,
                    cache_key,
                    &proposal,
                    &candidate,
                    candidate_sections,
                    candidate_provenance,
                ),
                _ => keep_active(
                    ctx,
                    cache_key,
                    &active_text,
                    &candidate,
                    candidate_sections,
                    candidate_provenance,
                    &active_sections,
                    &active_provenance,
                ),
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
    candidate_sections: &HashMap<String, String>,
    candidate_provenance: &PromptProvenance,
) -> (Option<String>, HeaderAdoption, bool) {
    match proposal.kind {
        PromptUpdateKind::Replacement => {
            let candidate = candidate
                .clone()
                .expect("replacement proposal has a candidate");
            freeze_header(
                ctx,
                cache_key,
                &candidate,
                candidate_sections,
                candidate_provenance,
            );
            (Some(candidate), HeaderAdoption::Adopt, true)
        }
        PromptUpdateKind::Removal => {
            ctx.set_internal_variable(cache_key, Value::Null);
            freeze_sections(ctx, cache_key, &HashMap::new());
            ctx.set_internal_variable(
                frozen_provenance_key(cache_key),
                Value::Object(Default::default()),
            );
            (None, HeaderAdoption::RemoveActive, true)
        }
    }
}

fn apply_adopted_full(
    ctx: &NodeExecutionContext,
    cache_key: &str,
    proposal: &PromptUpdateProposal,
    candidate: &Option<String>,
    candidate_sections: &HashMap<String, String>,
    candidate_provenance: &PromptProvenance,
) -> (
    Option<String>,
    HeaderAdoption,
    bool,
    HashMap<String, String>,
    PromptProvenance,
) {
    let (sections, provenance) = match proposal.kind {
        PromptUpdateKind::Replacement => (candidate_sections.clone(), candidate_provenance.clone()),
        PromptUpdateKind::Removal => (HashMap::new(), PromptProvenance::default()),
    };
    let (header, adoption, replaced) = apply_adopted(
        ctx,
        cache_key,
        proposal,
        candidate,
        candidate_sections,
        candidate_provenance,
    );
    (header, adoption, replaced, sections, provenance)
}

/// Freeze and return the outcome of keeping the active header: the
/// active text when one exists, otherwise the candidate (first
/// assembly defines the prompt).
fn keep_active(
    ctx: &NodeExecutionContext,
    cache_key: &str,
    active_text: &str,
    candidate: &Option<String>,
    candidate_sections: &HashMap<String, String>,
    candidate_provenance: &PromptProvenance,
    active_sections: &HashMap<String, String>,
    active_provenance: &PromptProvenance,
) -> (
    Option<String>,
    HeaderAdoption,
    bool,
    HashMap<String, String>,
    PromptProvenance,
) {
    let from_candidate = candidate.as_deref() == Some(active_text) || active_text.is_empty();
    let kept = if from_candidate {
        candidate.clone().unwrap_or_else(|| active_text.to_string())
    } else {
        active_text.to_string()
    };
    let adoption = if active_text.is_empty() {
        HeaderAdoption::Adopt
    } else {
        HeaderAdoption::KeepActive
    };
    let (sections, provenance) = if from_candidate && candidate.is_some() {
        (candidate_sections.clone(), candidate_provenance.clone())
    } else {
        (active_sections.clone(), active_provenance.clone())
    };
    freeze_header(ctx, cache_key, &kept, &sections, &provenance);
    (Some(kept), adoption, false, sections, provenance)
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
    let timeout_ms = node_ask_timeout_ms(ctx).or_else(|| {
        ctx.prompt_update_config
            .as_ref()
            .map(|config| config.resolved_ask_timeout_ms())
            .unwrap_or_else(|| {
                wf_types::config::prompt_update::PromptUpdateConfig::default()
                    .resolved_ask_timeout_ms()
            })
    });
    if let Some(timeout_ms) = timeout_ms {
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
    let response = match timeout_ms {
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
    let fallback_config = wf_types::config::prompt_update::PromptUpdateConfig::default();
    let config = ctx
        .prompt_update_config
        .as_ref()
        .unwrap_or(&fallback_config);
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

        let (effective, adoption, replaced, _, _) = resolve_header_adoption(
            &ctx,
            "source-a",
            Some("new header".to_string()),
            PromptCandidateSource::Present,
            &HashMap::new(),
            &wf_execution_shared::agent_prompt::PromptProvenance::default(),
            &conversation,
        )
        .await;
        assert_eq!(effective.as_deref(), Some("new header"));
        assert_eq!(adoption, HeaderAdoption::Adopt);
        assert!(replaced);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // A later node in the same execution reuses the frozen text
        // even when its own render differs, without asking again.
        let applied = conversation_with_header("new header");
        let (effective, adoption, replaced, _, _) = resolve_header_adoption(
            &ctx,
            "source-a",
            Some("another render".to_string()),
            PromptCandidateSource::Present,
            &HashMap::new(),
            &wf_execution_shared::agent_prompt::PromptProvenance::default(),
            &applied,
        )
        .await;
        assert_eq!(effective.as_deref(), Some("new header"));
        assert_eq!(adoption, HeaderAdoption::Adopt);
        assert!(!replaced);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // A conversation still carrying a different header counts as a
        // replacement even on a cache hit, so compression semantics match
        // the first-decision path.
        let stale = conversation_with_header("old header");
        let (effective, adoption, replaced, _, _) = resolve_header_adoption(
            &ctx,
            "source-a",
            Some("another render".to_string()),
            PromptCandidateSource::Present,
            &HashMap::new(),
            &wf_execution_shared::agent_prompt::PromptProvenance::default(),
            &stale,
        )
        .await;
        assert_eq!(effective.as_deref(), Some("new header"));
        assert_eq!(adoption, HeaderAdoption::Adopt);
        assert!(replaced);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn handler_deferral_keeps_active_header_frozen() {
        let calls = Arc::new(AtomicUsize::new(0));
        let ctx = context_with_handler(HeaderAdoption::KeepActive, calls);
        let conversation = conversation_with_header("old header");

        let (effective, adoption, replaced, _, _) = resolve_header_adoption(
            &ctx,
            "source-b",
            Some("new header".to_string()),
            PromptCandidateSource::Present,
            &HashMap::new(),
            &wf_execution_shared::agent_prompt::PromptProvenance::default(),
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

        let (effective, adoption, replaced, _, _) = resolve_header_adoption(
            &ctx,
            "source-c",
            None,
            PromptCandidateSource::MissingTemplate,
            &HashMap::new(),
            &wf_execution_shared::agent_prompt::PromptProvenance::default(),
            &conversation,
        )
        .await;
        assert_eq!(effective, None);
        assert_eq!(adoption, HeaderAdoption::RemoveActive);
        assert!(replaced);

        // The frozen marker replays for later nodes with any render.
        let (effective, adoption, _, _, _) = resolve_header_adoption(
            &ctx,
            "source-c",
            Some("resurrected".to_string()),
            PromptCandidateSource::Present,
            &HashMap::new(),
            &wf_execution_shared::agent_prompt::PromptProvenance::default(),
            &conversation,
        )
        .await;
        assert_eq!(effective, None);
        assert_eq!(adoption, HeaderAdoption::RemoveActive);
    }

    fn conversation_with_sections(text: &str, sections: &HashMap<String, String>) -> Vec<Message> {
        let mut header = Message::system_text(text.to_string());
        let object = sections
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        header.metadata = Some(HashMap::from([(
            wf_execution_shared::agent_prompt::PROMPT_SECTIONS_METADATA_KEY.to_string(),
            Value::Object(object),
        )]));
        vec![header]
    }

    #[tokio::test]
    async fn cosmetic_only_change_syncs_without_asking() {
        let calls = Arc::new(AtomicUsize::new(0));
        let ctx = context_with_handler(HeaderAdoption::Adopt, calls.clone());
        let active_sections: HashMap<String, String> =
            HashMap::from([("base".to_string(), "hash-base-old".to_string())]);
        // Trailing-whitespace-only difference: cosmetic classification
        // must sync without asking and without compression semantics.
        let conversation = conversation_with_sections("old header  ", &active_sections);
        let candidate_sections: HashMap<String, String> =
            HashMap::from([("base".to_string(), "hash-base-new".to_string())]);

        let (effective, adoption, replaced, sections, _) = resolve_header_adoption(
            &ctx,
            "source-cosmetic",
            Some("old header".to_string()),
            PromptCandidateSource::Present,
            &candidate_sections,
            &wf_execution_shared::agent_prompt::PromptProvenance::default(),
            &conversation,
        )
        .await;
        assert_eq!(effective.as_deref(), Some("old header"));
        assert_eq!(adoption, HeaderAdoption::Adopt);
        assert!(!replaced, "cosmetic sync must not trigger compression");
        assert_eq!(
            sections.get("base").map(String::as_str),
            Some("hash-base-new")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0, "cosmetic sync never asks");
    }

    #[test]
    fn canonical_fingerprint_ignores_map_construction_order() {
        let config_a: wf_types::agent::AgentConfig = serde_json::from_value(serde_json::json!({
            "system_prompt_template_variables": {"b": "2", "a": "1"}
        }))
        .expect("config a");
        let config_b: wf_types::agent::AgentConfig = serde_json::from_value(serde_json::json!({
            "system_prompt_template_variables": {"a": "1", "b": "2"}
        }))
        .expect("config b");
        let fp_a =
            canonical_source_fingerprint(Some(&config_a), Some("/work"), true, &[], &[], &[], &[]);
        let fp_b =
            canonical_source_fingerprint(Some(&config_b), Some("/work"), true, &[], &[], &[], &[]);
        assert_eq!(fp_a, fp_b);
        // Fields that cannot change the rendered header must not bust
        // the freeze: only the prompt-relevant subset is keyed.
        let config_unrelated: wf_types::agent::AgentConfig =
            serde_json::from_value(serde_json::json!({
                "system_prompt_template_variables": {"a": "1", "b": "2"},
                "max_iterations": 99,
                "token_limit": 12345
            }))
            .expect("config unrelated");
        let fp_unrelated = canonical_source_fingerprint(
            Some(&config_unrelated),
            Some("/work"),
            true,
            &[],
            &[],
            &[],
            &[],
        );
        assert_eq!(
            fp_a, fp_unrelated,
            "unrelated fields must not bust the freeze"
        );
        let fp_other_workdir =
            canonical_source_fingerprint(Some(&config_a), Some("/other"), true, &[], &[], &[], &[]);
        assert_ne!(fp_a, fp_other_workdir);
    }

    #[tokio::test]
    async fn render_failure_freezes_active_header_for_the_execution() {
        let calls = Arc::new(AtomicUsize::new(0));
        let ctx = context_with_handler(HeaderAdoption::Adopt, calls.clone());
        let conversation = conversation_with_header("old header");

        let (effective, adoption, _, _, _) = resolve_header_adoption(
            &ctx,
            "source-render-failed",
            None,
            PromptCandidateSource::RenderFailed,
            &HashMap::new(),
            &wf_execution_shared::agent_prompt::PromptProvenance::default(),
            &conversation,
        )
        .await;
        assert_eq!(effective.as_deref(), Some("old header"));
        assert_eq!(adoption, HeaderAdoption::Adopt);

        // Once frozen, a recovered render later in the same execution
        // does not flip the header.
        let (effective, _, _, _, _) = resolve_header_adoption(
            &ctx,
            "source-render-failed",
            Some("recovered header".to_string()),
            PromptCandidateSource::Present,
            &HashMap::new(),
            &wf_execution_shared::agent_prompt::PromptProvenance::default(),
            &conversation,
        )
        .await;
        assert_eq!(effective.as_deref(), Some("old header"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}
