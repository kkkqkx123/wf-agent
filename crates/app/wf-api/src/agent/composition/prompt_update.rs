//! Blocking prompt-update confirmation for the direct agent path.
//!
//! The request is persisted first so clients can list and answer it,
//! the wait channel is registered before publishing, and the response
//! resolves through the shared interaction registry — the same flow
//! the workflow handler slot drives, so both paths share one record
//! shape, one event and one timeout rule. The record carries both
//! rendered headers so the separate diff entry can render on demand;
//! the popup surface itself only needs the proposal statistics.
//!
//! A candidate a session already deferred is not asked again: the
//! host deferral memory short-circuits the ask before any record is
//! written.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use wf_execution_shared::agent_prompt::{
    adopt_stable_header_full, detect_prompt_update_detailed, history_message_count,
    parse_prompt_update_decision, prompt_update_prompt_text, stable_header_sections,
    stable_header_text, HeaderAdoption, PromptUpdateHandler, PromptUpdateKind,
    PromptUpdateProposal, PromptUpdateRequest,
};
use wf_types::config::prompt_update::{PromptUpdateConfig, PromptUpdatePolicy};
use wf_types::events::{BaseEvent, EventType};
use wf_types::UserInteractionStorageMetadata;

use crate::agent::agent_execution::RunAgentLoopParams;
use crate::entity::user_interaction::AgentUserInteractionEventRecord;
use crate::infra::context::{ApiContext, PromptUpdateDeferrals};
use crate::infra::error::{ApiError, ApiResult};

/// Interaction type recorded for prompt update confirmations.
pub const PROMPT_UPDATE_INTERACTION_TYPE: &str = "prompt_update";

/// Owned handle over the context pieces the persisted prompt-update
/// flow touches, mirroring the tool approval flow's parts struct so
/// handlers can work without holding the whole application context.
pub(crate) struct PromptUpdateFlow {
    storage: Arc<wf_storage::context::StorageContext>,
    event_bus: Arc<wf_core::EventBus>,
    user_interaction_handler: Arc<
        tokio::sync::RwLock<
            Option<Arc<dyn crate::entity::user_interaction::UserInteractionHandler>>,
        >,
    >,
    config: PromptUpdateConfig,
    deferrals: Arc<PromptUpdateDeferrals>,
}

impl PromptUpdateFlow {
    fn from_context(ctx: &ApiContext) -> Self {
        Self {
            storage: ctx.storage.clone(),
            event_bus: ctx.event_bus.clone(),
            user_interaction_handler: ctx.user_interaction_handler.clone(),
            config: ctx.resolved_prompt_update_config(),
            deferrals: ctx.prompt_update_deferrals.clone(),
        }
    }

    fn from_parts(
        storage: Arc<wf_storage::context::StorageContext>,
        event_bus: Arc<wf_core::EventBus>,
        user_interaction_handler: Arc<
            tokio::sync::RwLock<
                Option<Arc<dyn crate::entity::user_interaction::UserInteractionHandler>>,
            >,
        >,
        config: PromptUpdateConfig,
        deferrals: Arc<PromptUpdateDeferrals>,
    ) -> Self {
        Self {
            storage,
            event_bus,
            user_interaction_handler,
            config,
            deferrals,
        }
    }
}

/// Host prompt-update handler backed by the persisted interaction
/// flow. Installed into workflow execution contexts so `AGENT_LOOP`
/// boundary asks share the direct path's record, event and timeout
/// semantics exactly.
pub struct PersistedPromptUpdateHandler {
    flow: PromptUpdateFlow,
}

impl PersistedPromptUpdateHandler {
    /// Build a handler for the application context.
    pub fn new(ctx: &ApiContext) -> Self {
        Self {
            flow: PromptUpdateFlow::from_context(ctx),
        }
    }

    /// Build a handler from explicit parts (runtime bootstrap points
    /// that assemble executions before the application context).
    pub fn from_parts(
        storage: Arc<wf_storage::context::StorageContext>,
        event_bus: Arc<wf_core::EventBus>,
        user_interaction_handler: Arc<
            tokio::sync::RwLock<
                Option<Arc<dyn crate::entity::user_interaction::UserInteractionHandler>>,
            >,
        >,
        config: PromptUpdateConfig,
        deferrals: Arc<PromptUpdateDeferrals>,
    ) -> Self {
        Self {
            flow: PromptUpdateFlow::from_parts(
                storage,
                event_bus,
                user_interaction_handler,
                config,
                deferrals,
            ),
        }
    }
}

#[async_trait::async_trait]
impl PromptUpdateHandler for PersistedPromptUpdateHandler {
    async fn decide(&self, request: &PromptUpdateRequest) -> HeaderAdoption {
        match request_prompt_update_decision_in(
            &self.flow,
            &request.execution_id,
            &request.session_key,
            &request.proposal,
            &request.active_text,
            &request.candidate_text,
            request.timeout_ms,
        )
        .await
        {
            Ok(decision) => decision,
            Err(error) => {
                tracing::warn!(
                    execution_id = %request.execution_id,
                    error = %error,
                    "prompt update confirmation failed; deferring to the active header"
                );
                HeaderAdoption::KeepActive
            }
        }
    }
}

/// Request a user decision on one detected prompt change and block
/// until it is answered or the configured ask timeout elapses.
/// Malformed answers, timeouts, and cancellations all defer to the
/// snapshot: an unanswered ask must never degrade into adoption.
pub async fn request_prompt_update_decision(
    ctx: &ApiContext,
    execution_id: &str,
    proposal: &PromptUpdateProposal,
    active_text: &str,
    candidate_text: &str,
) -> ApiResult<HeaderAdoption> {
    let flow = PromptUpdateFlow::from_context(ctx);
    let session_key = format!("execution:{execution_id}");
    request_prompt_update_decision_in(
        &flow,
        execution_id,
        &session_key,
        proposal,
        active_text,
        candidate_text,
        None,
    )
    .await
}

async fn request_prompt_update_decision_in(
    flow: &PromptUpdateFlow,
    execution_id: &str,
    session_key: &str,
    proposal: &PromptUpdateProposal,
    active_text: &str,
    candidate_text: &str,
    timeout_override_ms: Option<u64>,
) -> ApiResult<HeaderAdoption> {
    let ttl_ms = flow.config.resolved_deferred_candidate_ttl_ms();
    let update_kind = match proposal.kind {
        PromptUpdateKind::Replacement => "replacement",
        PromptUpdateKind::Removal => "removal",
    };
    if flow.deferrals.was_deferred(
        session_key,
        &proposal.active_hash,
        &proposal.candidate_hash,
        update_kind,
        ttl_ms,
    ) {
        return Ok(HeaderAdoption::KeepActive);
    }

    let interaction_id = wf_common::generate_id();
    let request_data = serde_json::json!({
        "kind": PROMPT_UPDATE_INTERACTION_TYPE,
        "update_kind": update_kind,
        // Generic question surfaces (TUI overlay, CLI stdin prompt)
        // render prompt + options and answer with the picked label;
        // the decision parser accepts the bare "apply" answer.
        "prompt": prompt_update_prompt_text(proposal),
        "options": ["apply", "defer"],
        "active_hash": proposal.active_hash,
        "candidate_hash": proposal.candidate_hash,
        "active_chars": proposal.active_chars,
        "candidate_chars": proposal.candidate_chars,
        "added_lines": proposal.added_lines,
        "removed_lines": proposal.removed_lines,
        "source_kind": proposal.source_kind,
        "template_id": proposal.template_id,
        "builtin_fallback": proposal.builtin_fallback,
        "project_files": proposal.project_files.iter().map(|file| serde_json::json!({
            "path": file.path,
            "hash": file.hash,
        })).collect::<Vec<_>>(),
        "active_text": active_text,
        "candidate_text": candidate_text,
    });
    let interaction = UserInteractionStorageMetadata {
        id: interaction_id.clone(),
        execution_id: execution_id.to_string(),
        interaction_type: PROMPT_UPDATE_INTERACTION_TYPE.to_string(),
        status: "pending".to_string(),
        request_data: request_data.clone(),
        response_data: None,
        result_data: None,
        error: None,
        created_at: wf_common::now(),
        responded_at: None,
    };
    crate::entity::user_interaction::save_interaction(&flow.storage, &interaction).await?;

    // Register the wait before publishing so a fast response cannot
    // race it; the wait removes its own registry entry on drop.
    let wait = wf_execution_shared::interaction::InteractionWait::new(
        interaction_id.clone(),
        wf_execution_shared::interaction::interaction_registry().register(interaction_id.clone()),
    );

    let mut metadata: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    metadata.insert(
        "interaction_id".to_string(),
        Value::String(interaction_id.clone()),
    );
    metadata.insert(
        "kind".to_string(),
        Value::String(PROMPT_UPDATE_INTERACTION_TYPE.to_string()),
    );
    metadata.insert(
        "prompt".to_string(),
        Value::String(prompt_update_prompt_text(proposal)),
    );
    metadata.insert(
        "candidate_hash".to_string(),
        Value::String(proposal.candidate_hash.clone()),
    );
    metadata.insert(
        "added_lines".to_string(),
        serde_json::json!(proposal.added_lines),
    );
    metadata.insert(
        "removed_lines".to_string(),
        serde_json::json!(proposal.removed_lines),
    );
    let event = BaseEvent {
        id: wf_types::Id::new(),
        r#type: EventType::FollowupQuestionRequested,
        timestamp: wf_common::now(),
        workflow_id: None,
        execution_id: Some(wf_types::Id::from(execution_id.to_string())),
        agent_loop_id: None,
        event_name: Some("prompt_update_requested".to_string()),
        metadata: Some(metadata),
    };
    let _ = flow.event_bus.publish(event);

    let record = AgentUserInteractionEventRecord {
        id: interaction_id.clone(),
        execution_id: execution_id.to_string(),
        interaction_type: PROMPT_UPDATE_INTERACTION_TYPE.to_string(),
        status: "pending".to_string(),
        request_data: request_data.clone(),
        response_data: None,
        result_data: None,
        created_at: interaction.created_at,
        responded_at: None,
    };
    if let Some(handler) = flow.user_interaction_handler.read().await.as_ref() {
        handler.on_interaction(&record);
    }

    let timeout_ms = timeout_override_ms
        .filter(|ms| *ms > 0)
        .or_else(|| flow.config.resolved_ask_timeout_ms());
    let response = match timeout_ms {
        Some(timeout_ms) => {
            match tokio::time::timeout(Duration::from_millis(timeout_ms), wait).await {
                Ok(Ok(value)) => Some(value),
                Ok(Err(_)) | Err(_) => {
                    // Record the deferral so the pending list does not
                    // keep an undecidable entry alive forever.
                    let mut stored = interaction;
                    stored.status = "responded".to_string();
                    stored.response_data = Some(serde_json::json!({"decision": "defer"}));
                    stored.responded_at = Some(wf_common::now());
                    let _ =
                        crate::entity::user_interaction::save_interaction(&flow.storage, &stored)
                            .await;
                    None
                }
            }
        }
        None => match wait.await {
            Ok(value) => Some(value),
            Err(_) => None,
        },
    };
    let decision = match response {
        Some(value) => parse_prompt_update_decision(&value),
        None => HeaderAdoption::KeepActive,
    };
    match decision {
        HeaderAdoption::Adopt => {
            flow.deferrals.forget(
                session_key,
                &proposal.active_hash,
                &proposal.candidate_hash,
                update_kind,
            );
        }
        _ => {
            flow.deferrals.remember(
                session_key,
                &proposal.active_hash,
                &proposal.candidate_hash,
                update_kind,
                ttl_ms,
            );
        }
    }
    Ok(decision)
}

/// Resolve run params at the task boundary: template defaults and
/// assembly run with the active header kept, the candidate is then
/// decided by the configured policy — Auto adopts (with optional
/// pre-adopt compression), Ask blocks on the persisted confirmation,
/// Snapshot keeps the active header. This is the single direct-path
/// adoption point; synchronous assembly alone never decides.
pub async fn resolve_run_params_at_task_boundary(
    ctx: &ApiContext,
    params: RunAgentLoopParams,
) -> ApiResult<RunAgentLoopParams> {
    // A pinned run resolves its template from the stored snapshot at
    // this boundary and never participates in prompt-update adoption:
    // the pin is frozen for the whole loop, so no live-template header
    // can be adopted mid-conversation.
    let pinned_version = params
        .definition_version
        .clone()
        .or_else(|| params.config.definition_version.clone());
    if let Some(version) = pinned_version {
        return resolve_pinned_run_params(ctx, params, &version).await;
    }
    let config = ctx.resolved_prompt_update_config();
    let policy = config.resolved_policy();
    let active_before = stable_header_text(&params.input.conversation);
    let active_sections_before = stable_header_sections(&params.input.conversation);
    let session_key = conversation_session_key(&params.input.conversation, &active_before);

    // Assembly must keep the active header for every policy here:
    // Auto adopts explicitly below so compression and removal share
    // one decision point instead of splitting across call sites.
    let env = wf_execution_shared::agent_prompt::PromptEnvironment::new(
        Some(ctx.registries.as_ref()),
        Some(ctx.tool_registry.as_ref()),
        ctx.metrics.as_deref(),
    )
    .with_prompt_update_policy(PromptUpdatePolicy::Snapshot);
    let mut params = super::resolve_run_params(&env, params)?;

    // Detection also runs under Snapshot: the policy still keeps the
    // active header, but the boundary outcome stays observable
    // instead of silently pending forever.
    let agent_config = super::resolve_template(&ctx.registries, params.config.agent_id.as_str())
        .and_then(|template| template.definition.config);
    let assembled =
        super::assemble_candidate(&env, agent_config.as_ref(), &params.config, &params.input);
    let Some(mut proposal) = detect_prompt_update_detailed(
        active_before.as_deref(),
        &active_sections_before,
        assembled.stable_header.as_deref(),
        &assembled.section_fingerprints,
        assembled.prompt_source,
    ) else {
        if assembled.stable_header.is_none()
            && assembled.prompt_source
                == wf_execution_shared::agent_prompt::PromptCandidateSource::RenderFailed
            && active_before.is_some()
        {
            tracing::warn!(
                agent_id = %params.config.agent_id,
                "system prompt template failed to render at the task boundary; keeping the active header"
            );
        }
        return Ok(params);
    };
    proposal.record_provenance(&assembled.provenance);
    let candidate_text = assembled.stable_header.clone().unwrap_or_default();
    let active_text = active_before.clone().unwrap_or_default();

    if policy == PromptUpdatePolicy::Snapshot && !proposal.cosmetic_only {
        tracing::info!(
            agent_id = %params.config.agent_id,
            active_hash = %proposal.active_hash,
            candidate_hash = %proposal.candidate_hash,
            source_kind = %proposal.source_kind,
            changed_sections = ?proposal.changed_sections,
            "prompt update kept by snapshot policy at the task boundary"
        );
        return Ok(params);
    }

    let adopted = if proposal.cosmetic_only {
        true
    } else {
        match policy {
            PromptUpdatePolicy::Auto => true,
            PromptUpdatePolicy::Ask => {
                let execution_id = format!(
                    "prompt-update-{}",
                    proposal
                        .candidate_hash
                        .get(..16)
                        .unwrap_or(&proposal.candidate_hash)
                );
                let flow = PromptUpdateFlow::from_context(ctx);
                let decision = request_prompt_update_decision_in(
                    &flow,
                    &execution_id,
                    &session_key,
                    &proposal,
                    &active_text,
                    &candidate_text,
                    None,
                )
                .await?;
                decision == HeaderAdoption::Adopt
            }
            PromptUpdatePolicy::Snapshot => false,
        }
    };
    if !adopted {
        return Ok(params);
    }

    if !proposal.cosmetic_only
        && config.compress_before_adopt_enabled()
        && history_message_count(&params.input.conversation)
            >= config.resolved_compress_min_history_messages()
    {
        let limits = wf_execution_shared::resolve_effective_compaction_limits(
            ctx.execution_limits
                .as_ref()
                .and_then(|limits| limits.compaction.clone()),
        );
        let keep_tail = limits
            .recent_raw_turns
            .unwrap_or(wf_execution_shared::RECENT_RAW_TURNS_DEFAULT);
        wf_execution_shared::agent_prompt::compress_history_before_adopt(
            &ctx.llm_gateway,
            &params.config.model,
            &mut params.input.conversation,
            keep_tail,
        )
        .await;
    }
    match proposal.kind {
        PromptUpdateKind::Replacement => {
            adopt_stable_header_full(
                &mut params.input.conversation,
                &candidate_text,
                &assembled.section_fingerprints,
                &assembled.provenance,
            );
        }
        PromptUpdateKind::Removal => {
            wf_execution_shared::agent_prompt::remove_stable_header(&mut params.input.conversation);
        }
    }
    Ok(params)
}

/// Resolve run params for a definition-pinned run.
///
/// The pinned snapshot is loaded from storage, composed into the same
/// template view the live registry would produce (governance fields
/// from the snapshot's own metadata, never the live entry), and applied
/// through the shared post-resolution path. Builtin templates have no
/// stored snapshot and are rejected explicitly instead of silently
/// falling back to the live template; a missing snapshot fails the run
/// before execution starts.
async fn resolve_pinned_run_params(
    ctx: &ApiContext,
    mut params: RunAgentLoopParams,
    version: &str,
) -> ApiResult<RunAgentLoopParams> {
    wf_types::version::parse_business_version(version).map_err(ApiError::Validation)?;
    let agent_id = params.config.agent_id.to_string();
    if agent_id.is_empty() || agent_id == super::MAIN_AGENT_TEMPLATE_ID {
        return Err(ApiError::Validation(format!(
            "agent '{agent_id}' is a builtin template without stored snapshots and cannot be pinned to version '{version}'"
        )));
    }
    let snapshot =
        crate::template::template_library::get_agent_template_version(ctx, &agent_id, version)
            .await?;
    let mut template = crate::template::template_library::library_entry(&ctx.registries, &snapshot);
    let metadata = snapshot.metadata.as_ref();
    template.is_public = metadata.and_then(|m| m.is_public);
    template.is_system = metadata.and_then(|m| m.is_system);
    template.enabled = metadata.and_then(|m| m.enabled);
    template.is_published = metadata.and_then(|m| m.published);
    let env = wf_execution_shared::agent_prompt::PromptEnvironment::new(
        Some(ctx.registries.as_ref()),
        Some(ctx.tool_registry.as_ref()),
        ctx.metrics.as_deref(),
    )
    .with_prompt_update_policy(PromptUpdatePolicy::Snapshot);
    let (config, input) = super::apply_resolved_template(
        &env,
        params.config.clone(),
        params.input.clone(),
        &template,
    )?;
    params.config = config;
    params.input = input;
    params.definition_version = Some(version.to_string());
    params.config.definition_version = Some(version.to_string());
    Ok(params)
}

/// Stable deferral-memory identity for one carried conversation: the
/// first non-system message id survives across turns and across stable
/// header replacement or removal. Conversations without one fall back
/// to the first message id, then to the active header hash, which
/// still scopes deferral to the exact transition.
fn conversation_session_key(
    conversation: &[wf_types::message::Message],
    active_before: &Option<String>,
) -> String {
    if let Some(first) = conversation
        .iter()
        .find(|message| message.role != wf_types::message::MessageRole::System)
    {
        let id = first.id.to_string();
        if !id.is_empty() {
            return format!("conversation:{id}");
        }
    }
    if let Some(first) = conversation.first() {
        let id = first.id.to_string();
        if !id.is_empty() {
            return format!("conversation:{id}");
        }
    }
    match active_before {
        Some(active) => format!(
            "active:{}",
            wf_execution_shared::agent_prompt::prompt_header_hash(active)
        ),
        None => "conversation:ephemeral".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_execution_shared::agent_prompt::detect_prompt_update_with_source;
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;
    use wf_types::message::{Message, MessageContentValue, MessageRole};
    use wf_types::Id;

    fn make_ctx() -> Arc<ApiContext> {
        Arc::new(ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        ))
    }

    fn proposal() -> PromptUpdateProposal {
        detect_prompt_update_with_source(
            Some("old header"),
            Some("new header"),
            wf_execution_shared::agent_prompt::PromptCandidateSource::Present,
        )
        .expect("proposal")
    }

    async fn respond(
        storage: &StorageContext,
        expected_execution: &str,
        response: Value,
    ) -> String {
        // Poll the pending list until the ask is persisted, then answer.
        for _ in 0..200 {
            let pending =
                crate::entity::user_interaction::list_interactions_by_status(storage, "pending")
                    .await
                    .expect("list pending");
            if let Some(record) = pending
                .iter()
                .find(|item| item.execution_id == expected_execution)
            {
                let id = record.id.clone();
                crate::entity::user_interaction::respond_interaction(
                    storage,
                    &id,
                    Some(response),
                    None,
                )
                .await
                .expect("respond should resolve");
                return id;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("prompt update ask was never persisted");
    }

    #[tokio::test]
    async fn approved_ask_persists_record_and_adopts() {
        let ctx = make_ctx();
        let prop = proposal();
        let storage = ctx.storage.clone();
        let responder =
            tokio::spawn(
                async move { respond(&storage, "exec-ask", serde_json::json!("apply")).await },
            );
        let decision =
            request_prompt_update_decision(&ctx, "exec-ask", &prop, "old header", "new header")
                .await
                .expect("decision");
        assert_eq!(decision, HeaderAdoption::Adopt);
        responder.await.expect("responder");
    }

    #[tokio::test]
    async fn web_answer_shape_adopts() {
        let ctx = make_ctx();
        let prop = proposal();
        let storage = ctx.storage.clone();
        let responder = tokio::spawn(async move {
            respond(
                &storage,
                "exec-web",
                serde_json::json!({"answers": [{"selectedValue": "apply", "customInput": null}]}),
            )
            .await
        });
        let decision =
            request_prompt_update_decision(&ctx, "exec-web", &prop, "old header", "new header")
                .await
                .expect("decision");
        assert_eq!(decision, HeaderAdoption::Adopt);
        responder.await.expect("responder");
    }

    #[tokio::test]
    async fn deferred_candidate_is_not_asked_twice_in_one_session() {
        let ctx = make_ctx();
        let mut ctx = Arc::try_unwrap(ctx).ok().expect("sole owner");
        ctx = ctx.with_prompt_update(PromptUpdateConfig {
            policy: Some(PromptUpdatePolicy::Ask),
            ..PromptUpdateConfig::default()
        });
        let ctx = Arc::new(ctx);
        let prop = proposal();
        let storage = ctx.storage.clone();
        let responder = tokio::spawn(async move {
            respond(
                &storage,
                "exec-defer",
                serde_json::json!({"decision": "defer"}),
            )
            .await
        });
        let first =
            request_prompt_update_decision(&ctx, "exec-defer", &prop, "old header", "new header")
                .await
                .expect("first decision");
        assert_eq!(first, HeaderAdoption::KeepActive);
        responder.await.expect("responder");

        // Same execution key + candidate: remembered, no second record.
        let second =
            request_prompt_update_decision(&ctx, "exec-defer", &prop, "old header", "new header")
                .await
                .expect("second decision");
        assert_eq!(second, HeaderAdoption::KeepActive);
        let pending =
            crate::entity::user_interaction::list_interactions_by_status(&ctx.storage, "pending")
                .await
                .expect("list pending");
        assert!(pending.is_empty(), "deferred candidate must not re-ask");
    }

    #[tokio::test]
    async fn unanswered_ask_times_out_to_deferral() {
        let mut ctx = Arc::try_unwrap(make_ctx()).ok().expect("sole owner");
        ctx = ctx.with_prompt_update(PromptUpdateConfig {
            policy: Some(PromptUpdatePolicy::Ask),
            ask_timeout_ms: Some(20),
            ..PromptUpdateConfig::default()
        });
        let ctx = Arc::new(ctx);
        let decision = request_prompt_update_decision(
            &ctx,
            "exec-timeout",
            &proposal(),
            "old header",
            "new header",
        )
        .await
        .expect("decision");
        assert_eq!(decision, HeaderAdoption::KeepActive);
        let pending =
            crate::entity::user_interaction::list_interactions_by_status(&ctx.storage, "pending")
                .await
                .expect("list pending");
        assert!(pending.is_empty(), "timed-out ask is recorded as responded");
    }

    fn loop_config(agent_id: &str) -> wf_tools::callback::AgentLoopConfig {
        wf_tools::callback::AgentLoopConfig {
            definition_version: None,
            file_scope: None,
            agent_id: Id::from(agent_id.to_string()),
            model: "mock".into(),
            generation: None,
            max_iterations: None,
            max_execution_time: None,
            hooks: Vec::new(),
            available_tool_names: None,
            initial_tool_names: Vec::new(),
            discoverable_tool_names: Vec::new(),
            enable_general_tool: None,
            activated_tool_names: Vec::new(),
            hidden_tool_names: Vec::new(),
            tool_call_protocol: None,
            token_limit: None,
            token_warning_threshold: None,
            enable_token_tracking: None,
            general_description: None,
            discoverable_metadata_block: None,
            history_normalization: false,
            context_schema: None,
            context_strict: None,
            temporary_mode: None,
            checkpoint_message_interval: None,
            compaction_engine: None,
            compaction_engine_config: None,
            dynamic_context: None,
        }
    }

    fn boundary_ctx(policy: PromptUpdatePolicy, extra: PromptUpdateConfig) -> Arc<ApiContext> {
        let regs = Arc::new(ResourceRegistries::new());
        wf_resource::registry::register_item_skip(
            regs.agent_templates(),
            "@standard/main".into(),
            wf_resource::predefined::agent_templates::main_agent_template(),
        );
        wf_resource::predefined::agent_prompts::register(
            &regs,
            &wf_resource::registry::RegisterOptions::default(),
        );
        let mut config = extra;
        config.policy = Some(policy);
        Arc::new(ApiContext::new(StorageContext::new_memory(), regs).with_prompt_update(config))
    }

    fn boundary_params() -> RunAgentLoopParams {
        let input = wf_tools::callback::AgentLoopInput {
            message: "next task".into(),
            context: Default::default(),
            conversation: vec![
                Message::system_text("old header".to_string()),
                Message {
                    id: Id::from("turn-1"),
                    role: MessageRole::User,
                    content: MessageContentValue::Text("previous task".to_string()),
                    timestamp: wf_common::now(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_calls: None,
                    thinking: None,
                    thinking_signature: None,
                    metadata: None,
                },
            ],
            images: Vec::new(),
        };
        RunAgentLoopParams::new(loop_config("@standard/main"), input)
    }

    async fn answer_next_prompt_update(storage: &StorageContext, response: Value) {
        for _ in 0..200 {
            let pending =
                crate::entity::user_interaction::list_interactions_by_status(storage, "pending")
                    .await
                    .expect("list pending");
            if let Some(record) = pending
                .iter()
                .find(|item| item.interaction_type == PROMPT_UPDATE_INTERACTION_TYPE)
            {
                crate::entity::user_interaction::respond_interaction(
                    storage,
                    &record.id.clone(),
                    Some(response),
                    None,
                )
                .await
                .expect("respond should resolve");
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("prompt update ask was never persisted");
    }

    #[tokio::test]
    async fn boundary_ask_approved_adopts_candidate_with_note() {
        let ctx = boundary_ctx(PromptUpdatePolicy::Ask, PromptUpdateConfig::default());
        let storage = ctx.storage.clone();
        let responder = tokio::spawn(async move {
            answer_next_prompt_update(&storage, serde_json::json!({"decision": "apply"})).await;
        });
        let params = resolve_run_params_at_task_boundary(&ctx, boundary_params())
            .await
            .expect("boundary resolves");
        responder.await.expect("responder");
        let header = stable_header_text(&params.input.conversation).expect("header present");
        assert_ne!(header, "old header");
        assert!(
            header.contains("software engineering assistant"),
            "{header}"
        );
        assert!(
            params
                .input
                .conversation
                .iter()
                .any(|m| m.text_content().contains("System prompt updated")),
            "adoption note carried"
        );
    }

    #[tokio::test]
    async fn boundary_ask_deferred_keeps_active_header() {
        let ctx = boundary_ctx(PromptUpdatePolicy::Ask, PromptUpdateConfig::default());
        let storage = ctx.storage.clone();
        let responder = tokio::spawn(async move {
            answer_next_prompt_update(&storage, serde_json::json!({"decision": "defer"})).await;
        });
        let params = resolve_run_params_at_task_boundary(&ctx, boundary_params())
            .await
            .expect("boundary resolves");
        responder.await.expect("responder");
        assert_eq!(
            stable_header_text(&params.input.conversation).as_deref(),
            Some("old header")
        );
    }

    #[tokio::test]
    async fn boundary_ask_timeout_keeps_active_header() {
        let extra = PromptUpdateConfig {
            ask_timeout_ms: Some(20),
            ..PromptUpdateConfig::default()
        };
        let ctx = boundary_ctx(PromptUpdatePolicy::Ask, extra);
        let params = resolve_run_params_at_task_boundary(&ctx, boundary_params())
            .await
            .expect("boundary resolves");
        assert_eq!(
            stable_header_text(&params.input.conversation).as_deref(),
            Some("old header")
        );
    }

    #[tokio::test]
    async fn boundary_auto_adopts_without_asking() {
        let ctx = boundary_ctx(PromptUpdatePolicy::Auto, PromptUpdateConfig::default());
        let params = resolve_run_params_at_task_boundary(&ctx, boundary_params())
            .await
            .expect("boundary resolves");
        let header = stable_header_text(&params.input.conversation).expect("header present");
        assert!(
            header.contains("software engineering assistant"),
            "{header}"
        );
        let pending =
            crate::entity::user_interaction::list_interactions_by_status(&ctx.storage, "pending")
                .await
                .expect("list pending");
        assert!(pending.is_empty(), "auto never asks");
    }

    #[tokio::test]
    async fn boundary_snapshot_keeps_active_header() {
        let ctx = boundary_ctx(PromptUpdatePolicy::Snapshot, PromptUpdateConfig::default());
        let params = resolve_run_params_at_task_boundary(&ctx, boundary_params())
            .await
            .expect("boundary resolves");
        assert_eq!(
            stable_header_text(&params.input.conversation).as_deref(),
            Some("old header")
        );
    }

    #[tokio::test]
    async fn boundary_auto_removes_header_when_template_missing() {
        let mut template = wf_resource::predefined::agent_templates::main_agent_template();
        template.id = "test-agent".into();
        if let Some(config) = template.definition.config.as_mut() {
            config.system_prompt = None;
            config.system_prompt_template_id = Some("test.missing".to_string());
            config.dynamic_context = None;
        }
        let regs = Arc::new(ResourceRegistries::new());
        wf_resource::registry::register_item_skip(
            regs.agent_templates(),
            "test-agent".into(),
            template,
        );
        let ctx = Arc::new(
            ApiContext::new(StorageContext::new_memory(), regs).with_prompt_update(
                PromptUpdateConfig {
                    policy: Some(PromptUpdatePolicy::Auto),
                    ..PromptUpdateConfig::default()
                },
            ),
        );
        let mut params = boundary_params();
        params.config.agent_id = Id::from("test-agent");
        let params = resolve_run_params_at_task_boundary(&ctx, params)
            .await
            .expect("boundary resolves");
        assert_eq!(stable_header_text(&params.input.conversation), None);
        assert!(
            params
                .input
                .conversation
                .iter()
                .any(|m| m.text_content().contains("System prompt removed")),
            "removal note carried"
        );
    }

    #[test]
    fn session_key_surfaces_first_message_id() {
        let message = Message {
            id: Id::from("msg-1"),
            role: MessageRole::User,
            content: MessageContentValue::Text("hi".to_string()),
            timestamp: wf_common::now(),
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        };
        assert_eq!(
            conversation_session_key(std::slice::from_ref(&message), &None),
            "conversation:msg-1"
        );
    }

    fn pinned_definition(max_iterations: u32) -> wf_types::agent::AgentDefinition {
        serde_json::from_value(serde_json::json!({
            "id": "agent-pin",
            "name": "Pinned agent",
            "version": "1.0.0",
            "config": {"profile_id": "pinned-profile", "max_iterations": max_iterations},
            "created_at": 1000,
            "updated_at": 1000,
        }))
        .expect("test definition parses")
    }

    /// A pinned run resolves from the stored snapshot even when the live
    /// formal definition has moved on, and freezes the version into both
    /// the params and the loop config.
    #[tokio::test]
    async fn pinned_run_resolves_from_snapshot_and_freezes_version() {
        use wf_storage::adapter::agent::AgentStorageAdapter;
        use wf_storage::adapter::base::BaseStorageAdapter;
        let ctx = boundary_ctx(PromptUpdatePolicy::Auto, PromptUpdateConfig::default());
        let snapshot = pinned_definition(7);
        ctx.storage.agent.save(&pinned_definition(3)).await.unwrap();
        ctx.storage
            .agent
            .save_version(
                "agent-pin",
                "1.0.0",
                wf_types::SnapshotKind::Release,
                "manual",
                &snapshot,
            )
            .await
            .unwrap();

        let mut params = boundary_params();
        params.config = loop_config("agent-pin");
        params.definition_version = Some("1.0.0".into());
        let resolved = resolve_run_params_at_task_boundary(&ctx, params)
            .await
            .unwrap();
        assert_eq!(resolved.config.max_iterations, Some(7));
        assert_eq!(resolved.definition_version.as_deref(), Some("1.0.0"));
        assert_eq!(resolved.config.definition_version.as_deref(), Some("1.0.0"));
        // The active header is untouched: a pinned run never adopts.
        assert_eq!(resolved.input.conversation[0].text_content(), "old header");
    }

    #[tokio::test]
    async fn pinned_run_rejects_missing_snapshot_and_builtin() {
        let ctx = boundary_ctx(PromptUpdatePolicy::Snapshot, PromptUpdateConfig::default());

        let mut params = boundary_params();
        params.config = loop_config("agent-pin");
        params.definition_version = Some("9.9.9".into());
        let err = resolve_run_params_at_task_boundary(&ctx, params)
            .await
            .unwrap_err();
        assert!(
            matches!(err, ApiError::NotFound { .. }),
            "missing snapshot must fail before execution: {err:?}"
        );

        // The builtin main agent has no stored snapshot: pinning it is a
        // validation error, never a silent fall back to the live view.
        let mut params = boundary_params();
        params.definition_version = Some("1.0.0".into());
        let err = resolve_run_params_at_task_boundary(&ctx, params)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, ApiError::Validation(message) if message.contains("cannot be pinned")),
            "{err:?}"
        );

        let mut params = boundary_params();
        params.config = loop_config("agent-pin");
        params.definition_version = Some("1.0".into());
        let err = resolve_run_params_at_task_boundary(&ctx, params)
            .await
            .unwrap_err();
        assert!(
            matches!(err, ApiError::Validation(_)),
            "malformed version must be rejected: {err:?}"
        );
    }
}
