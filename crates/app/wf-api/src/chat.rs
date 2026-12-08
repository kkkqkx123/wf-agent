//! Chat execution chain: tool-free multi-turn question answering.
//!
//! A chat session is one conversation anchored by a session id. The
//! conversation itself lives in the message store, so a session survives a
//! restart and its transcript can be replayed. The executor is the tool-free
//! chat primitive: no tools, no iterations, no checkpoints and no agent loop
//! events are published.

pub mod starter;

use std::sync::Arc;

use serde_json::Value;
use tokio::sync::mpsc::{self, error::TrySendError};
use tokio_util::sync::CancellationToken;

use wf_chat::hooks::{after_turn_data, before_turn_data, gate_denial, turn_state};
use wf_chat::turn_accumulator::{AccumAction, TurnAccumulator};
use wf_chat::ChatSession;
use wf_llm::MessageStream;
use wf_storage::adapter::base::BaseStorageAdapter;
use wf_types::events::ExecutionStreamEvent;
use wf_types::execution::ExecutionType;
use wf_types::{AgentExecution, ExecutionStatus, Id, ReplyState};

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};
use crate::infra::stream::ExecutionEventStream;

/// Definition id stamped on chat session records. A chat has no agent
/// template behind it, so the record names the executor instead.
pub const CHAT_SESSION_DEFINITION_ID: &str = "@chat";

/// Parameters of one chat turn.
#[derive(Debug, Clone)]
pub struct ChatTurnParams {
    /// LLM profile id that serves the turn.
    pub profile_id: String,
    /// The user text of this turn.
    pub message: String,
    /// Structured image payload of the turn; textless turns are accepted
    /// only when images ride along.
    pub images: Vec<wf_types::message::UserImageInput>,
    /// Session anchor. Absent starts a new chat session.
    pub session_id: Option<String>,
    /// Canonical business directory the turn was sent from. Stamped onto
    /// the persisted session record; `None` keeps the turn unowned.
    pub directory: Option<String>,
}

/// Run one chat turn and stream it.
///
/// The session id anchors the conversation: an absent id starts a new
/// session, a present one continues the stored conversation.
pub async fn stream(ctx: &ApiContext, params: ChatTurnParams) -> ApiResult<ExecutionEventStream> {
    let profile_id = params.profile_id.trim().to_string();
    if profile_id.is_empty() {
        return Err(ApiError::Validation(
            "chat turn requires a profile id".into(),
        ));
    }
    let message = params.message.trim().to_string();
    let (mention_messages, mention_images, mention_receipts) =
        crate::agent::composition::resolve_mentions(ctx, &message).await;
    let mut images = params.images;
    images.extend(mention_images);
    if let Some(reason) = ctx.chat_host().validate(&message, &images) {
        return Err(ApiError::Validation(reason));
    }
    let session_id = resolve_session_id(params.session_id.as_deref());
    // A session that already has a conversation tree keeps its history there;
    // serving the same id from the linear entry would fork the transcript.
    crate::conversation::store::require_linear_shape(ctx, &session_id).await?;
    // Gate before any message or session record is written. A denial must
    // leave the linear session exactly as it was.
    let gate = ctx
        .chat_host()
        .fire_hook(
            &session_id,
            wf_types::hook::BEFORE_CHAT_TURN,
            before_turn_data(&session_id, &message, images.len()),
            &CancellationToken::new(),
        )
        .await;
    if let Some(reason) = gate_denial(&gate) {
        return Err(ApiError::Conflict(format!(
            "turn rejected by hook: {reason}"
        )));
    }
    let directory = params.directory.clone();
    let history = crate::agent::agent_message::conversation_history(ctx, &session_id, None).await?;
    // The conversation of a session is ordered by the stored timestamps, and
    // the messages of one turn can share a millisecond. The turn therefore
    // continues the ledger from the last stored message, so the order of the
    // conversation is total.
    let ledger_base = history
        .iter()
        .map(|message| message.timestamp)
        .max()
        .unwrap_or(0)
        .max(wf_common::now());
    let mut session = ChatSession::new(profile_id.clone());
    session.restore(history);
    let injected = mention_messages.len() + usize::from(!mention_receipts.is_empty());
    for mention in mention_messages {
        session.restore(vec![mention]);
    }
    if !mention_receipts.is_empty() {
        let lines: Vec<String> = mention_receipts
            .iter()
            .map(|receipt| {
                if receipt.truncated {
                    format!("@{} → {} (truncated)", receipt.reference, receipt.outcome)
                } else {
                    format!("@{} → {}", receipt.reference, receipt.outcome)
                }
            })
            .collect();
        let mut receipt_message =
            crate::dynamic_context_message(format!("mention receipts: {}", lines.join("; ")));
        if let Ok(json) = serde_json::to_string(&mention_receipts) {
            if let Some(metadata) = receipt_message.metadata.as_mut() {
                metadata.insert(
                    "mention_receipts".to_string(),
                    serde_json::Value::String(json),
                );
            }
        }
        session.restore(vec![receipt_message]);
    }
    let request = session
        .begin_turn(&message, &images, Some(&session_id))
        .map_err(|e| ApiError::Validation(e.to_string()))?;

    // Request shaping, same helper as the engine paths. Response shaping on
    // this path lands with the session gating batch: it must also recompute
    // the stored content hash, which is the session batch's concern.
    let shaped = wf_execution_shared::middleware::llm::apply_request(
        &ctx.chat_host().middleware_chain(),
        wf_execution_shared::middleware::MiddlewarePurpose::Chat,
        0,
        &request,
    )
    .await;
    let request = shaped.0.as_ref();

    let mut provider_stream = ctx
        .llm_gateway
        .generate_stream(request, None)
        .await
        .map_err(ApiError::from)?;

    let (tx, rx) = mpsc::channel(256);
    let storage = ctx.storage.clone();
    let host = ctx.chat_host();
    let chain = host.middleware_chain();
    let started_at = wf_common::now();
    let driver = tokio::spawn(async move {
        let outcome = drive_turn(&mut provider_stream, &mut session, &tx, &chain).await;
        finish_turn(
            &storage,
            &session_id,
            &profile_id,
            started_at,
            &outcome,
            directory,
        )
        .await;
        let event = match &outcome {
            TurnOutcome::Completed { answer, .. } => {
                persist_messages(&storage, &session_id, &session, ledger_base, injected).await;
                ExecutionStreamEvent::Completed {
                    result: Value::String(answer.clone()),
                    iterations: 0,
                }
            }
            TurnOutcome::Failed { error } => ExecutionStreamEvent::Failed {
                error: error.clone(),
            },
            TurnOutcome::Interrupted { reason } => ExecutionStreamEvent::Interrupted {
                reason: reason.clone(),
            },
        };
        let state = turn_state(outcome.reply_state());
        let answer_chars = outcome.answer_chars();
        host.fire_hook(
            &session_id,
            wf_types::hook::AFTER_CHAT_TURN,
            after_turn_data(&session_id, None, None, state, answer_chars),
            &CancellationToken::new(),
        )
        .await;
        let _ = tx.send(event).await;
    });
    Ok(ExecutionEventStream::new(rx).with_task(driver))
}

/// Copy a linear chat session into a fresh one and return the new session id.
///
/// Fork belongs to chat, not to the tree: a linear session carries no edges, so
/// its fork is the message sequence re-anchored to a new session id with fresh
/// message ids. The source session is never touched — a fork must leave the
/// conversation it was taken from exactly as it was. Tree sessions are refused
/// because their shape lives in a tree document; copying that document is a
/// separate capability of the tree entry.
pub async fn fork_session(
    ctx: &ApiContext,
    source_id: &str,
    directory: Option<String>,
) -> ApiResult<String> {
    crate::conversation::require_chat_session(ctx, source_id).await?;
    crate::conversation::store::require_linear_shape(ctx, source_id).await?;

    let messages = crate::agent::agent_message::conversation_history(ctx, source_id, None).await?;
    if messages.is_empty() {
        return Err(ApiError::Conflict(format!(
            "session '{source_id}' has no messages to fork"
        )));
    }
    let source = ctx
        .storage
        .agent_execution
        .load(source_id)
        .await?
        .ok_or_else(|| ApiError::not_found("chat session", source_id))?;
    let profile_id = source
        .context
        .as_ref()
        .and_then(|context| context.profile_id.clone());
    // The fork inherits the directory it was forked from unless the caller
    // names one: a session copied across workspaces would otherwise look like
    // it had always lived in the new one.
    let directory = directory.or_else(|| source.directory.clone());

    let forked_id = wf_common::generate_id();
    crate::conversation::store::record_session(
        ctx,
        &forked_id,
        profile_id.as_deref(),
        directory,
        None,
    )
    .await?;
    crate::conversation::store::pin_session_shape(
        ctx,
        &forked_id,
        wf_types::conversation::SessionShape::Linear,
    )
    .await?;

    // Message ids are primary keys, so the copy must re-key every one of them.
    // Timestamps are re-based instead of copied: the source timestamps can share
    // a millisecond, and the copied conversation still has to read in order.
    let base = messages
        .iter()
        .map(|message| message.timestamp)
        .min()
        .unwrap_or_else(wf_common::now)
        .saturating_sub(1);
    for (index, mut message) in messages.into_iter().enumerate() {
        message.id = wf_common::generate_id();
        message.timestamp = base.saturating_add(1).saturating_add(index as i64);
        let record = crate::entity::message::record(&forked_id, Some(&forked_id), message);
        ctx.storage.message.save(&record).await?;
    }
    Ok(forked_id)
}

/// Outcome of one streamed chat turn.
enum TurnOutcome {
    Completed { answer: String },
    Failed { error: String },
    Interrupted { reason: String },
}

impl TurnOutcome {
    /// Tree-state equivalent published on the observation hook.
    fn reply_state(&self) -> ReplyState {
        match self {
            Self::Completed { .. } => ReplyState::Kept,
            Self::Failed { .. } => ReplyState::Failed,
            Self::Interrupted { .. } => ReplyState::Interrupted,
        }
    }

    /// Length of the settled answer, before it is published to subscribers.
    fn answer_chars(&self) -> usize {
        match self {
            Self::Completed { answer } => answer.chars().count(),
            Self::Failed { .. } | Self::Interrupted { .. } => 0,
        }
    }
}

/// Consume the provider stream, forwarding deltas to the consumer and
/// collecting the assistant reply.
async fn drive_turn(
    stream: &mut Box<dyn MessageStream>,
    session: &mut ChatSession,
    tx: &mpsc::Sender<ExecutionStreamEvent>,
    chain: &wf_execution_shared::middleware::MiddlewareChain,
) -> TurnOutcome {
    // Event classification and text/usage folding are shared with the
    // conversation turn driver. Only this sink layer — SSE frames and the
    // disconnect check — stays local to the chat chain.
    let mut acc = TurnAccumulator::new();
    while let Some(event) = stream.next().await {
        let action = match event {
            Ok(event) => acc.consume(event),
            Err(error) => {
                return TurnOutcome::Failed {
                    error: error.to_string(),
                }
            }
        };
        let frame = match action {
            AccumAction::Text(content) => ExecutionStreamEvent::LlmDelta { content },
            AccumAction::Reasoning(content) => ExecutionStreamEvent::ReasoningDelta { content },
            AccumAction::Usage(usage) => ExecutionStreamEvent::Usage {
                prompt_tokens: usage.prompt_tokens,
                completion_tokens: usage.completion_tokens,
                cost: usage.total_cost,
                reasoning_tokens: usage.reasoning_tokens,
                cache_read_tokens: usage.cache_read_tokens,
                cache_write_tokens: usage.cache_write_tokens,
                total_tokens: Some(usage.total_tokens).filter(|total| *total > 0),
            },
            AccumAction::Failed(error) => return TurnOutcome::Failed { error },
            AccumAction::Interrupted(reason) => return TurnOutcome::Interrupted { reason },
            AccumAction::None => continue,
        };
        if !send_frame(tx, frame).await {
            return TurnOutcome::Failed {
                error: "chat consumer disconnected".to_string(),
            };
        }
    }
    let Some(message) = acc.assistant else {
        return TurnOutcome::Failed {
            error: acc.missing_message_reason("chat stream ended without a final message"),
        };
    };
    // Shape the body before it enters the session ledger. Streamed deltas
    // remain provider text; the terminal result follows the stored body.
    let message = wf_execution_shared::middleware::llm::apply_response(
        chain,
        wf_execution_shared::middleware::MiddlewarePurpose::Chat,
        0,
        message,
        &wf_execution_shared::middleware::llm::LlmResponseMeta {
            model: None,
            prompt_tokens: acc.usage.as_ref().map(|usage| usage.prompt_tokens),
            completion_tokens: acc.usage.as_ref().map(|usage| usage.completion_tokens),
            raw_text_hash: wf_execution_shared::middleware::llm::text_fingerprint(&acc.answer),
        },
    )
    .await
    .0;
    session.record_reply(message, acc.usage.as_ref());
    let stored = session
        .view_messages()
        .last()
        .map(|message| message.text_content())
        .unwrap_or_default();
    let answer = if stored.trim().is_empty() {
        acc.answer.clone()
    } else {
        stored
    };
    TurnOutcome::Completed { answer }
}

/// Persist the messages a completed turn added under the session anchor.
///
/// The stored timestamp is the order of the conversation, so the turn's
/// messages are stamped past the last stored one. A provider timestamp that
/// is already later is kept, because it does not disturb the order.
async fn persist_messages(
    storage: &Arc<wf_storage::context::StorageContext>,
    session_id: &str,
    session: &ChatSession,
    ledger_base: i64,
    injected: usize,
) {
    // The user turn and the assistant reply are the two messages the turn
    // added; mention context restored ahead of the turn persists with them.
    let history = session.history();
    let added = history.len().saturating_sub(2 + injected);
    for (index, message) in history[added..].iter().enumerate() {
        let stamp = ledger_base + 1 + index as i64;
        let mut stored = message.clone();
        stored.timestamp = stored.timestamp.max(stamp);
        let record = crate::entity::message::record(session_id, Some(session_id), stored);
        if let Err(error) = storage.message.save(&record).await {
            tracing::warn!(
                target: "wf_api",
                session_id,
                message_id = %message.id,
                error = %error,
                "failed to persist chat message"
            );
        }
    }
}

/// Write the session record of the chat, naming the executor and the model
/// so a replay can tell what ran.
async fn finish_turn(
    storage: &Arc<wf_storage::context::StorageContext>,
    session_id: &str,
    profile_id: &str,
    started_at: i64,
    outcome: &TurnOutcome,
    directory: Option<String>,
) {
    let (status, error) = match outcome {
        TurnOutcome::Completed { .. } => (ExecutionStatus::Completed, None),
        TurnOutcome::Failed { error } => (ExecutionStatus::Failed, Some(error.clone())),
        TurnOutcome::Interrupted { reason } => (ExecutionStatus::Cancelled, Some(reason.clone())),
    };
    // The session keeps the start time and the owning directory of its
    // first turn, so the record spans the whole conversation rather than
    // the last turn, and a workspace switch mid-session cannot reassign
    // earlier turns to the new directory.
    let existing = storage
        .agent_execution
        .load(session_id)
        .await
        .ok()
        .flatten();
    let session_started_at = existing
        .as_ref()
        .map(|record| record.started_at)
        .unwrap_or(started_at);
    let directory = existing
        .as_ref()
        .and_then(|record| record.directory.clone())
        .or(directory);
    // Carry the stored runtime config forward: the linear entry must not erase
    // what a previous turn recorded, and the shape it pins here is what keeps
    // the tree entry from adopting this history later.
    let mut context = existing
        .as_ref()
        .and_then(|record| record.context.clone())
        .unwrap_or_default();
    context.profile_id = Some(profile_id.to_string());
    context
        .session_shape
        .get_or_insert(wf_types::conversation::SessionShape::Linear);
    let record = AgentExecution {
        id: Id::from(session_id.to_string()),
        definition_id: Id::from(CHAT_SESSION_DEFINITION_ID.to_string()),
        execution_type: ExecutionType::Chat,
        status,
        current_iteration: 0,
        tool_call_count: 0,
        iteration_history: None,
        started_at: session_started_at,
        completed_at: Some(wf_common::now()),
        error,
        context: Some(context),
        loop_config: None,
        permanently_failed_tools: None,
        hierarchy: None,

        rerun_of: None,
        directory,
    };
    if let Err(err) = storage.agent_execution.save(&record).await {
        tracing::warn!(
            target: "wf_api",
            session_id,
            error = %err,
            "failed to persist chat session record"
        );
    }
}

/// The session anchor of a turn: the caller's id when it carries one, a
/// fresh id otherwise.
fn resolve_session_id(requested: Option<&str>) -> String {
    match requested.map(str::trim) {
        Some(id) if !id.is_empty() => id.to_string(),
        _ => wf_common::generate_id(),
    }
}

/// Send one frame to the consumer. Overflow is dropped rather than stalling
/// the provider stream; terminal frames always wait for the consumer.
async fn send_frame(tx: &mpsc::Sender<ExecutionStreamEvent>, event: ExecutionStreamEvent) -> bool {
    let terminal = matches!(
        event,
        ExecutionStreamEvent::Completed { .. }
            | ExecutionStreamEvent::Failed { .. }
            | ExecutionStreamEvent::Interrupted { .. }
    );
    if terminal {
        return tx.send(event).await.is_ok();
    }
    match tx.try_send(event) {
        Ok(()) => true,
        Err(TrySendError::Closed(_)) => false,
        Err(TrySendError::Full(_)) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use wf_llm::{LlmGateway, LlmResponseSpec, MockLlmClient};
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;
    use wf_types::message::{MessageContentValue, MessageRole};

    fn make_ctx(replies: &[&str]) -> (Arc<ApiContext>, Arc<MockLlmClient>) {
        let mock = Arc::new(MockLlmClient::new());
        for reply in replies {
            mock.script(LlmResponseSpec::text(*reply));
        }
        let gateway = Arc::new(LlmGateway::new());
        gateway.register_mock("mock", mock.clone());
        let ctx = ApiContext::from_runtime_parts(
            Arc::new(StorageContext::new_memory()),
            Arc::new(ResourceRegistries::new()),
            Arc::new(wf_core::EventBus::new(64)),
            gateway,
            Arc::new(wf_tools::create_default_tool_registry()),
            None,
        );
        (Arc::new(ctx), mock)
    }

    /// Run one turn and drain the stream to its terminal frame.
    async fn run_turn(
        ctx: &ApiContext,
        profile_id: &str,
        message: &str,
        session_id: Option<&str>,
    ) -> Vec<ExecutionStreamEvent> {
        let mut stream = super::stream(
            ctx,
            ChatTurnParams {
                profile_id: profile_id.to_string(),
                message: message.to_string(),
                images: Vec::new(),
                session_id: session_id.map(str::to_string),
                directory: None,
            },
        )
        .await
        .expect("chat turn starts");
        let mut events = Vec::new();
        while let Some(event) = stream.next().await {
            let terminal = matches!(
                event,
                ExecutionStreamEvent::Completed { .. }
                    | ExecutionStreamEvent::Failed { .. }
                    | ExecutionStreamEvent::Interrupted { .. }
            );
            events.push(event);
            if terminal {
                break;
            }
        }
        events
    }

    #[tokio::test]
    async fn a_turn_streams_the_answer_and_completes() {
        let (ctx, _mock) = make_ctx(&["hello there"]);
        let events = run_turn(&ctx, "mock", "hi", Some("chat-session")).await;

        assert!(matches!(
            events.last(),
            Some(ExecutionStreamEvent::Completed { iterations: 0, .. })
        ));
        let answer: String = events
            .iter()
            .filter_map(|event| match event {
                ExecutionStreamEvent::LlmDelta { content } => Some(content.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(answer, "hello there");
    }

    #[tokio::test]
    async fn a_turn_persists_the_session_record_and_the_messages() {
        let (ctx, _mock) = make_ctx(&["stored answer"]);
        run_turn(&ctx, "mock", "remember this", Some("chat-session")).await;

        let record = ctx
            .storage
            .agent_execution
            .load("chat-session")
            .await
            .expect("session record readable")
            .expect("session record written");
        assert_eq!(record.execution_type, ExecutionType::Chat);
        assert_eq!(record.status, ExecutionStatus::Completed);
        assert_eq!(record.definition_id, CHAT_SESSION_DEFINITION_ID);
        assert_eq!(record.current_iteration, 0);
        assert_eq!(record.tool_call_count, 0);
        assert_eq!(
            record
                .context
                .as_ref()
                .and_then(|context| context.profile_id.as_deref()),
            Some("mock")
        );

        let messages =
            crate::agent::agent_message::conversation_history(&ctx, "chat-session", None)
                .await
                .expect("messages readable");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, MessageRole::User);
        assert_eq!(messages[1].role, MessageRole::Assistant);
    }

    #[tokio::test]
    async fn a_second_turn_continues_the_stored_conversation() {
        let (ctx, mock) = make_ctx(&["first answer", "second answer"]);
        run_turn(&ctx, "mock", "first question", Some("chat-session")).await;
        run_turn(&ctx, "mock", "second question", Some("chat-session")).await;

        let requests = mock.recorded_requests();
        assert_eq!(requests.len(), 2);
        // The second turn carries the stored conversation plus its own user
        // message, in the order the session recorded them.
        let second = &requests[1].messages;
        assert_eq!(second.len(), 3, "history continues: {:?}", second);
        assert_eq!(second[0].role, MessageRole::User);
        assert!(matches!(
            &second[0].content,
            MessageContentValue::Text(text) if text.contains("first question")
        ));
        assert_eq!(second[1].role, MessageRole::Assistant);
        assert!(matches!(
            &second[1].content,
            MessageContentValue::Text(text) if text.contains("first answer")
        ));
        assert_eq!(second[2].role, MessageRole::User);
        assert!(matches!(
            &second[2].content,
            MessageContentValue::Text(text) if text.contains("second question")
        ));

        let messages =
            crate::agent::agent_message::conversation_history(&ctx, "chat-session", None)
                .await
                .expect("messages readable");
        assert_eq!(messages.len(), 4);
        let roles: Vec<MessageRole> = messages
            .iter()
            .map(|message| message.role.clone())
            .collect();
        assert_eq!(
            roles,
            vec![
                MessageRole::User,
                MessageRole::Assistant,
                MessageRole::User,
                MessageRole::Assistant
            ]
        );
    }

    #[tokio::test]
    async fn a_turn_without_a_session_id_starts_its_own_session() {
        let (ctx, _mock) = make_ctx(&["answer"]);
        let mut stream = super::stream(
            &ctx,
            ChatTurnParams {
                profile_id: "mock".to_string(),
                message: "hi".to_string(),
                images: Vec::new(),
                session_id: None,
                directory: None,
            },
        )
        .await
        .expect("chat turn starts");
        while let Some(event) = stream.next().await {
            if matches!(event, ExecutionStreamEvent::Completed { .. }) {
                break;
            }
        }
        let sessions = crate::agent::agent_loop_registry::summaries(&ctx, None)
            .await
            .expect("summaries readable");
        let chat_sessions: Vec<_> = sessions
            .into_iter()
            .filter(|summary| summary.execution_type == ExecutionType::Chat)
            .collect();
        assert_eq!(chat_sessions.len(), 1);
    }

    #[tokio::test]
    async fn a_turn_resolves_mentions_and_persists_the_receipt() {
        let (ctx, _mock) = make_ctx(&["answer"]);
        let events = run_turn(&ctx, "mock", "see @nosuchkind:xyz", Some("chat-mentions")).await;
        assert!(matches!(
            events.last(),
            Some(ExecutionStreamEvent::Completed { iterations: 0, .. })
        ));
        let messages =
            crate::agent::agent_message::conversation_history(&ctx, "chat-mentions", None)
                .await
                .expect("messages readable");
        assert_eq!(messages.len(), 3);
        assert!(messages[0].text_content().contains("mention receipts"));
        assert!(messages[0].text_content().contains("unmatched"));
        assert!(messages[1].text_content().contains("see @nosuchkind:xyz"));
    }

    #[tokio::test]
    async fn a_blank_message_is_rejected_before_the_model_runs() {
        let (ctx, mock) = make_ctx(&["unused"]);
        let Err(err) = super::stream(
            &ctx,
            ChatTurnParams {
                profile_id: "mock".to_string(),
                message: "   ".to_string(),
                images: Vec::new(),
                session_id: Some("chat-session".to_string()),
                directory: None,
            },
        )
        .await
        else {
            panic!("a blank turn is refused");
        };
        assert!(matches!(err, ApiError::Validation(_)));
        assert_eq!(mock.recorded_count(), 0);
    }

    #[tokio::test]
    async fn before_chat_turn_veto_leaves_the_linear_session_empty() {
        use wf_execution_shared::hooks::{
            HookContext, HookHandler, HookHandlerRegistry, HookOutcome,
        };

        struct VetoLinear;

        #[async_trait::async_trait]
        impl HookHandler for VetoLinear {
            fn name(&self) -> &str {
                "veto-linear-turn"
            }

            async fn on_point(&self, _ctx: &HookContext) -> HookOutcome {
                HookOutcome::Veto {
                    reason: "policy: linear turns are disabled".to_string(),
                }
            }
        }

        let registry = Arc::new(HookHandlerRegistry::new());
        registry.register(wf_types::hook::BEFORE_CHAT_TURN, Arc::new(VetoLinear), 10);
        let mock = Arc::new(MockLlmClient::new());
        mock.script(LlmResponseSpec::text("unused"));
        let gateway = Arc::new(LlmGateway::new());
        gateway.register_mock("mock", mock.clone());
        let ctx = Arc::new(
            ApiContext::from_runtime_parts(
                Arc::new(StorageContext::new_memory()),
                Arc::new(ResourceRegistries::new()),
                Arc::new(wf_core::EventBus::new(64)),
                gateway,
                Arc::new(wf_tools::create_default_tool_registry()),
                None,
            )
            .with_hook_handler_registry(registry),
        );

        let Err(err) = super::stream(
            &ctx,
            ChatTurnParams {
                profile_id: "mock".to_string(),
                message: "hi".to_string(),
                images: Vec::new(),
                session_id: Some("hooked-linear".to_string()),
                directory: None,
            },
        )
        .await
        else {
            panic!("the gate must reject the turn");
        };
        assert!(matches!(&err, ApiError::Conflict(reason) if reason.contains("policy")));
        assert_eq!(mock.recorded_count(), 0);
        let history =
            crate::agent::agent_message::conversation_history(&ctx, "hooked-linear", None)
                .await
                .expect("history readable");
        assert!(history.is_empty(), "a denied turn must write nothing");
    }

    #[tokio::test]
    async fn a_missing_profile_is_rejected_before_the_model_runs() {
        let (ctx, mock) = make_ctx(&["unused"]);
        let Err(err) = super::stream(
            &ctx,
            ChatTurnParams {
                profile_id: "  ".to_string(),
                message: "hi".to_string(),
                images: Vec::new(),
                session_id: Some("chat-session".to_string()),
                directory: None,
            },
        )
        .await
        else {
            panic!("a turn without a profile is refused");
        };
        assert!(matches!(err, ApiError::Validation(_)));
        assert_eq!(mock.recorded_count(), 0);
    }
}
