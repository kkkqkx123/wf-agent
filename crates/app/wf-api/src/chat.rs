//! Chat execution chain: tool-free multi-turn question answering.
//!
//! A chat session is one conversation anchored by a session id. The
//! conversation itself lives in the message store, so a session survives a
//! restart and its transcript can be replayed. The executor is the tool-free
//! chat primitive: no tools, no iterations, no checkpoints and no agent loop
//! events are published.

pub mod anchors;
pub mod replay;
pub mod starter;

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::mpsc::{self, error::TrySendError};
use tokio_util::sync::CancellationToken;

use wf_chat::hooks::{after_turn_data, before_turn_data, gate_denial, turn_state};
use wf_chat::turn_accumulator::{AccumAction, TurnAccumulator};
use wf_chat::{ChatSession, ChatTemplate};
use wf_llm::MessageStream;
use wf_storage::adapter::base::BaseStorageAdapter;
use wf_storage::adapter::ChatAnchorStorageAdapter;
use wf_types::config::limits::{ChatContextPolicy, CompactionLimits};
use wf_types::events::ExecutionStreamEvent;
use wf_types::execution::ExecutionType;
use wf_types::{AgentExecution, ExecutionStatus, Id, ReplyState};

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};
use crate::infra::stream::ExecutionEventStream;

/// Definition id stamped on chat session records. A chat has no agent
/// template behind it, so the record names the executor instead.
pub const CHAT_SESSION_DEFINITION_ID: &str = "@chat";

/// Session-level bounded-context report for one linear chat session.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct ChatContextStatus {
    pub session_id: String,
    pub enabled: bool,
    pub total_messages: usize,
    pub hidden_messages: usize,
    pub fitting_tail_len: usize,
    pub hot_tokens: u64,
    pub context_limit: u64,
    pub window_tokens: u64,
    /// User-defined folding anchors on this session.
    pub anchor_count: usize,
    /// History messages replaced by anchor summaries in the projection.
    pub anchored_messages: usize,
}

/// Resolved per-turn budget: model window, request limit and thresholds.
struct ResolvedChatBudget {
    window_tokens: u64,
    context_limit: u64,
    limits: CompactionLimits,
}

/// Read-only bounded-context policy for linear chat. Disabled by default;
/// derived from the resolved infrastructure limits so no extra bootstrap
/// wiring is needed beyond `with_execution_limits`.
fn chat_policy(ctx: &ApiContext) -> ChatContextPolicy {
    ctx.execution_limits
        .as_ref()
        .and_then(|limits| limits.chat_context.clone())
        .unwrap_or_default()
}

fn chat_compaction_limits(ctx: &ApiContext) -> CompactionLimits {
    ctx.execution_limits
        .as_ref()
        .and_then(|limits| limits.compaction.clone())
        .unwrap_or_else(wf_execution_shared::compaction::builtin_compaction_limits)
}

/// Resolve the effective chat budget for one profile. `None` keeps the
/// historical unbounded behavior. An explicit `budget_tokens` wins and
/// synthesizes its window by inverting the budget percent; otherwise the
/// profile model window derives the limit. Unknown windows disable.
fn resolve_chat_budget(ctx: &ApiContext, profile_id: &str) -> Option<ResolvedChatBudget> {
    let policy = chat_policy(ctx);
    if policy.enabled != Some(true) {
        return None;
    }
    let limits = chat_compaction_limits(ctx);
    if let Some(explicit) = policy.budget_tokens.filter(|b| *b > 0) {
        let window = explicit
            .saturating_mul(100)
            .checked_div(wf_execution_shared::compaction::CONTEXT_BUDGET_PERCENT.max(1))
            .unwrap_or(explicit)
            .max(explicit);
        return Some(ResolvedChatBudget {
            window_tokens: window,
            context_limit: explicit,
            limits,
        });
    }
    let window = ctx
        .llm_gateway
        .profile_registry()
        .get(profile_id)
        .and_then(|profile| profile.context_window_size)
        .unwrap_or(0);
    if window == 0 {
        return None;
    }
    let limit = wf_execution_shared::compaction::context_budget_from_window(Some(window));
    if limit == 0 {
        return None;
    }
    Some(ResolvedChatBudget {
        window_tokens: u64::from(window),
        context_limit: limit,
        limits,
    })
}

/// Stateless bounded-context report: restores the stored history into a
/// scratch session, applies the same budget as the turn path and reports
/// what the read projection would hide. Never persists the narrowed view.
/// History messages covered by linear anchors: the union of the anchored
/// index ranges over a timestamp-ordered history.
fn count_anchored_messages(
    history: &[wf_types::message::Message],
    anchors: &[wf_types::ChatAnchorRecord],
) -> usize {
    use wf_types::message::anchors::AnchorPosition;
    let mut covered = vec![false; history.len()];
    for record in anchors {
        if let AnchorPosition::MessageRange {
            start_message_id,
            end_message_id,
        } = &record.anchor.position
        {
            let end = history
                .iter()
                .position(|message| message.id == *end_message_id);
            let start = start_message_id
                .as_deref()
                .and_then(|id| history.iter().position(|message| message.id == id))
                .unwrap_or(0);
            if let Some(end) = end {
                if start <= end && end < history.len() {
                    for flag in covered.iter_mut().take(end.saturating_add(1)).skip(start) {
                        *flag = true;
                    }
                }
            }
        }
    }
    covered.iter().filter(|flag| **flag).count()
}

pub async fn chat_context_status(
    ctx: &ApiContext,
    session_id: &str,
) -> ApiResult<ChatContextStatus> {
    let history = crate::agent::agent_message::conversation_history(ctx, session_id, None).await?;
    let total = history.len();
    let Some(budget) = ctx
        .storage
        .agent_execution
        .load(session_id)
        .await?
        .and_then(|record| record.context)
        .and_then(|context| context.profile_id)
        .and_then(|profile_id| resolve_chat_budget(ctx, &profile_id))
        .or_else(|| {
            let fallback = ctx
                .llm_gateway
                .profile_registry()
                .list()
                .into_iter()
                .next()
                .and_then(|profile| profile.context_window_size)
                .unwrap_or(0);
            if fallback == 0 {
                None
            } else {
                let limit =
                    wf_execution_shared::compaction::context_budget_from_window(Some(fallback));
                if limit == 0 {
                    None
                } else {
                    Some(ResolvedChatBudget {
                        window_tokens: u64::from(fallback),
                        context_limit: limit,
                        limits: chat_compaction_limits(ctx),
                    })
                }
            }
        })
    else {
        return Ok(ChatContextStatus {
            session_id: session_id.to_string(),
            enabled: false,
            total_messages: total,
            hidden_messages: 0,
            fitting_tail_len: total,
            hot_tokens: 0,
            context_limit: 0,
            window_tokens: 0,
            anchor_count: 0,
            anchored_messages: 0,
        });
    };
    let anchor_records = ctx
        .storage
        .chat_anchor
        .list_by_session(session_id)
        .await
        .map_err(ApiError::from)?;
    let anchor_count = anchor_records.len();
    let anchored_messages = count_anchored_messages(&history, &anchor_records);
    let history = anchors::apply_linear_anchors(history, &anchor_records);
    let mut session = ChatSession::new(String::new());
    session.restore(history);
    session.configure_budgets(budget.window_tokens, budget.context_limit, &budget.limits);
    let hot = session.hot_estimate();
    let hidden = session.ensure_within_budget();
    let fitting = session.view_messages().len();
    Ok(ChatContextStatus {
        session_id: session_id.to_string(),
        enabled: true,
        total_messages: total,
        hidden_messages: hidden,
        fitting_tail_len: fitting,
        hot_tokens: hot,
        context_limit: budget.context_limit,
        window_tokens: budget.window_tokens,
        anchor_count,
        anchored_messages,
    })
}

/// Cancel the in-flight chat turn for one session. Returns whether a driver
/// task was actually aborted. Dropping the SSE stream never cancels; only
/// this entrypoint (user cancel, new turn on the same session, shutdown)
/// stops the detached driver.
pub fn cancel_chat_turn(ctx: &ApiContext, session_id: &str) -> bool {
    ctx.execution_tasks.abort(session_id)
}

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
    /// Per-turn generation override merged over the profile generation.
    pub generation: Option<wf_types::llm::generation::LlmGenerationParams>,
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
    let anchor_records = ctx
        .storage
        .chat_anchor
        .list_by_session(&session_id)
        .await
        .map_err(ApiError::from)?;
    let history = anchors::apply_linear_anchors(history, &anchor_records);
    // A profile change migrates the restored history once: the previous
    // turn's profile is the one stamped on the stored session record.
    let previous_profile_id = ctx
        .storage
        .agent_execution
        .load(&session_id)
        .await
        .ok()
        .flatten()
        .and_then(|record| record.context)
        .and_then(|context| context.profile_id);
    let history = match previous_profile_id.as_deref() {
        Some(previous) if previous != profile_id => crate::llm::migrate_history_for_profile_change(
            ctx,
            &history,
            Some(previous),
            &profile_id,
        )?,
        _ => history,
    };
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
    let mut session = ChatSession::with_template(ChatTemplate {
        profile_id: profile_id.clone(),
        parameters: None,
        generation: params.generation.clone(),
        token_estimation: None,
    });
    session.restore(history);
    if let Some(budget) = resolve_chat_budget(ctx, &profile_id) {
        session.configure_budgets(budget.window_tokens, budget.context_limit, &budget.limits);
        let _ = session.ensure_within_budget();
    }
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
            crate::mention_context_message(format!("mention receipts: {}", lines.join("; ")));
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
    let tasks = ctx.execution_tasks.clone();
    let recorder = ctx.chat_turns.start_turn(&session_id).await;
    let host = ctx.chat_host();
    let chain = host.middleware_chain();
    let started_at = wf_common::now();
    // Single flight per session: a new turn on the same session cancels the
    // previous detached driver. Other sessions are unaffected, which keeps
    // cross-session runs isolated. Dropping the returned stream never
    // cancels the driver; only explicit cancel, a same-session turn or
    // shutdown stops it.
    tasks.abort(&session_id);
    let driver_session = session_id.clone();
    let register_id = session_id.clone();
    let tasks_for_driver = tasks.clone();
    let driver = tokio::spawn(async move {
        let outcome = drive_turn(&mut provider_stream, &mut session, &tx, &chain, &recorder).await;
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
        recorder.record(&event).await;
        let _ = tx.send(event).await;
        tasks_for_driver.unregister(&driver_session);
    });
    tasks.register(register_id, driver.abort_handle());
    Ok(ExecutionEventStream::new(rx))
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
    let mut anchor_id_map: HashMap<String, String> = HashMap::new();
    for (index, mut message) in messages.into_iter().enumerate() {
        anchor_id_map.insert(message.id.clone(), wf_common::generate_id());
        let fresh_id = anchor_id_map[&message.id].clone();
        message.id = fresh_id;
        message.timestamp = base.saturating_add(1).saturating_add(index as i64);
        let record = crate::entity::message::record(&forked_id, Some(&forked_id), message);
        ctx.storage.message.save(&record).await?;
    }
    // Anchors follow the fork with remapped message ids; the source keeps
    // its own anchors untouched.
    anchors::copy_anchors_for_fork(ctx, source_id, &forked_id, &anchor_id_map).await?;
    Ok(forked_id)
}

/// Copy a tree session into a fresh session and return the new session id.
///
/// The fork inherits the full visible state: messages, tree structure,
/// folding products, summaries and pool grafts. The source session is never
/// modified. Undo history restarts empty in the fork. An optional source
/// node selects which branch becomes the active leaf of the fork.
pub async fn fork_tree_session(
    ctx: &ApiContext,
    source_id: &str,
    source_node: Option<String>,
    directory: Option<String>,
) -> ApiResult<String> {
    use std::collections::HashMap;
    use wf_storage::adapter::base::BaseStorageAdapter;
    crate::conversation::require_chat_session(ctx, source_id).await?;
    let tree = crate::conversation::store::require_tree(ctx, source_id).await?;
    if let Some(ref node) = source_node {
        if !tree.nodes.contains_key(node) {
            return Err(ApiError::not_found("tree node", node));
        }
    }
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
        wf_types::conversation::SessionShape::Tree,
    )
    .await?;
    let mut id_map: HashMap<String, String> = HashMap::new();
    let mut fresh_by_old: HashMap<String, wf_types::message::Message> = HashMap::new();
    let mut fresh_messages: Vec<wf_types::message::Message> = Vec::with_capacity(messages.len());
    for mut message in messages {
        let old = message.id.clone();
        let fresh_id = wf_common::generate_id();
        message.id = fresh_id.clone();
        id_map.insert(old.clone(), fresh_id);
        fresh_by_old.insert(old, message.clone());
        fresh_messages.push(message);
    }
    let remap =
        |old: &str| -> String { id_map.get(old).cloned().unwrap_or_else(|| old.to_string()) };
    let rehash = |old: &str| -> String {
        fresh_by_old
            .get(old)
            .map(wf_chat::tree::message_hash)
            .unwrap_or_default()
    };
    let mut forked_tree = tree.clone();
    forked_tree.id = wf_types::Id::from(wf_common::generate_id());
    forked_tree.session_id = wf_types::Id::from(forked_id.clone());
    forked_tree.ops.clear();
    forked_tree.updated_at = wf_common::now();
    for node in forked_tree.nodes.values_mut() {
        let old_user = node.user.id.clone();
        node.user.id = remap(&old_user);
        node.user.hash = rehash(&old_user);
        for item in node.context.iter_mut() {
            let old = item.id.clone();
            item.id = remap(&old);
            item.hash = rehash(&old);
        }
        for item in node.superseded_user.iter_mut() {
            let old = item.id.clone();
            item.id = remap(&old);
            item.hash = rehash(&old);
        }
        if let Some(reply) = node.reply.as_mut() {
            let old = reply.message.id.clone();
            reply.message.id = remap(&old);
            reply.message.hash = rehash(&old);
            for item in reply.trace.iter_mut() {
                let old = item.id.clone();
                item.id = remap(&old);
                item.hash = rehash(&old);
            }
            for item in reply.superseded.iter_mut() {
                let old = item.id.clone();
                item.id = remap(&old);
                item.hash = rehash(&old);
            }
        }
    }
    if let Some(node) = source_node {
        forked_tree.active_leaf = Some(node);
    }
    let mut forked_pool: Vec<wf_types::PoolEntry> = Vec::with_capacity(forked_tree.pool.len());
    for entry in forked_tree.pool.drain(..) {
        let graft = crate::conversation::store::load_graft(ctx, &entry.graft_id).await?;
        let mut graft_copy = graft.clone();
        let fresh_graft_id = wf_common::generate_id();
        graft_copy.id = wf_types::Id::from(fresh_graft_id.clone());
        graft_copy.session_id = wf_types::Id::from(forked_id.clone());
        graft_copy.ops.clear();
        graft_copy.updated_at = wf_common::now();
        for node in graft_copy.nodes.values_mut() {
            let old_user = node.user.id.clone();
            if let Some(fresh) = fresh_by_old.get(&old_user) {
                node.user.id = remap(&old_user);
                node.user.hash = wf_chat::tree::message_hash(fresh);
            }
            for item in node.context.iter_mut() {
                let old = item.id.clone();
                if let Some(fresh) = fresh_by_old.get(&old) {
                    item.id = remap(&old);
                    item.hash = wf_chat::tree::message_hash(fresh);
                }
            }
            if let Some(reply) = node.reply.as_mut() {
                let old = reply.message.id.clone();
                if let Some(fresh) = fresh_by_old.get(&old) {
                    reply.message.id = remap(&old);
                    reply.message.hash = wf_chat::tree::message_hash(fresh);
                }
            }
        }
        ctx.storage.conversation_tree.save(&graft_copy).await?;
        forked_pool.push(wf_types::PoolEntry {
            graft_id: wf_types::Id::from(fresh_graft_id),
            ..entry
        });
    }
    forked_tree.pool = forked_pool;
    crate::conversation::store::save_tree(ctx, &forked_tree).await?;
    for message in fresh_messages {
        let record = crate::entity::message::record(&forked_id, Some(&forked_id), message);
        ctx.storage.message.save(&record).await?;
    }
    Ok(forked_id)
}

/// Dispatch one fork entrypoint for both session shapes.
pub async fn fork_any_session(
    ctx: &ApiContext,
    source_id: &str,
    source_node: Option<String>,
    directory: Option<String>,
) -> ApiResult<String> {
    if crate::conversation::store::load_existing(ctx, source_id)
        .await?
        .is_some()
    {
        return fork_tree_session(ctx, source_id, source_node, directory).await;
    }
    if source_node.is_some() {
        return Err(ApiError::Validation(
            "source_node only applies to tree sessions".to_string(),
        ));
    }
    fork_session(ctx, source_id, directory).await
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
/// collecting the assistant reply. The turn keeps running after the consumer
/// disconnects: frames after disconnect are dropped but the provider stream
/// is still drained so the turn persists instead of failing. Only explicit
/// cancel (abort handle), a same-session turn or shutdown stops the driver.
async fn drive_turn(
    stream: &mut Box<dyn MessageStream>,
    session: &mut ChatSession,
    tx: &mpsc::Sender<ExecutionStreamEvent>,
    chain: &wf_execution_shared::middleware::MiddlewareChain,
    recorder: &replay::TurnRecorder,
) -> TurnOutcome {
    // Event classification and text/usage folding are shared with the
    // conversation turn driver. Only this sink layer — SSE frames and the
    // disconnect check — stays local to the chat chain.
    let mut acc = TurnAccumulator::new();
    let mut detached = false;
    while let Some(event) = stream.next().await {
        let action = match event {
            Ok(event) => acc.consume(event),
            Err(error) => {
                return TurnOutcome::Failed {
                    error: error.to_string(),
                };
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
        if detached {
            recorder.record(&frame).await;
            continue;
        }
        recorder.record(&frame).await;
        if !send_frame(tx, frame).await {
            detached = true;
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
        definition_version: None,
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
                generation: None,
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
                generation: None,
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
                generation: None,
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
                generation: None,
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
    async fn bounded_context_stays_disabled_without_opt_in() {
        let (ctx, _mock) = make_ctx(&["answer"]);
        assert!(super::resolve_chat_budget(&ctx, "mock").is_none());
        let status = super::chat_context_status(&ctx, "chat-session")
            .await
            .expect("status readable");
        assert!(!status.enabled);
        assert_eq!(status.hidden_messages, 0);
    }

    #[tokio::test]
    async fn explicit_budget_truncates_long_history_and_reports_hidden() {
        use wf_types::config::limits::{ChatContextPolicy, LimitsConfig};
        use wf_types::message::{Message, MessageContentValue, MessageRole};
        let (base, _mock) = make_ctx(&["answer"]);
        let limits = LimitsConfig {
            chat_context: Some(ChatContextPolicy {
                enabled: Some(true),
                budget_tokens: Some(120),
            }),
            ..Default::default()
        };
        let ctx = Arc::new(
            ApiContext::from_runtime_parts(
                Arc::new(StorageContext::new_memory()),
                Arc::new(ResourceRegistries::new()),
                Arc::new(wf_core::EventBus::new(64)),
                base.llm_gateway.clone(),
                Arc::new(wf_tools::create_default_tool_registry()),
                None,
            )
            .with_execution_limits(limits),
        );
        crate::conversation::store::record_session(&ctx, "budgeted", Some("mock"), None, None)
            .await
            .expect("session record written");
        for index in 0..30 {
            let role = if index % 2 == 0 {
                MessageRole::User
            } else {
                MessageRole::Assistant
            };
            let message = Message {
                id: format!("m-{index}"),
                role,
                content: MessageContentValue::Text(format!(
                    "message {index} with enough body to consume budget {}",
                    "x".repeat(300)
                )),
                timestamp: 1000 + index as i64,
                tool_call_id: None,
                tool_name: None,
                tool_calls: None,
                thinking: None,
                thinking_signature: None,
                metadata: None,
            };
            crate::entity::message::add_message(&ctx, "budgeted", Some("budgeted"), message)
                .await
                .expect("message persisted");
        }
        let status = super::chat_context_status(&ctx, "budgeted")
            .await
            .expect("status readable");
        assert!(status.enabled);
        assert_eq!(status.total_messages, 30);
        assert!(
            status.hidden_messages > 0,
            "over-budget history hides a tail"
        );
        assert_eq!(
            status.hidden_messages + status.fitting_tail_len,
            status.total_messages
        );
        assert!(status.hot_tokens > 0);
        assert_eq!(status.context_limit, 120);
    }

    #[tokio::test]
    async fn linear_anchor_crud_projects_and_forks_with_remap() {
        use wf_types::message::{Message, MessageContentValue, MessageRole};
        let (ctx, _mock) = make_ctx(&[]);
        crate::conversation::store::record_session(&ctx, "anchored", None, None, None)
            .await
            .expect("session record written");
        for (index, text) in ["q-one", "a-one", "q-two"].iter().enumerate() {
            let message = Message {
                id: format!("lm-{index}"),
                role: if index % 2 == 0 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                content: MessageContentValue::Text((*text).to_string()),
                timestamp: 1000 + index as i64,
                tool_call_id: None,
                tool_name: None,
                tool_calls: None,
                thinking: None,
                thinking_signature: None,
                metadata: None,
            };
            let record = crate::entity::message::record("anchored", Some("anchored"), message);
            ctx.storage
                .message
                .save(&record)
                .await
                .expect("message saved");
        }
        let anchor = anchors::create_anchor(
            &ctx,
            "anchored",
            None,
            "lm-1".to_string(),
            "first exchange settled".to_string(),
            "tester".to_string(),
        )
        .await
        .expect("anchor created");
        assert!(anchors::create_anchor(
            &ctx,
            "anchored",
            None,
            "lm-2".to_string(),
            "overlap".to_string(),
            "tester".to_string(),
        )
        .await
        .is_err());
        let listed = anchors::list_anchors(&ctx, "anchored")
            .await
            .expect("anchors listed");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, anchor.id);
        let history = crate::agent::agent_message::conversation_history(&ctx, "anchored", None)
            .await
            .expect("history loaded");
        let records = ctx
            .storage
            .chat_anchor
            .list_by_session("anchored")
            .await
            .expect("anchor records loaded");
        let projected = anchors::apply_linear_anchors(history, &records);
        assert_eq!(projected.len(), 2);
        assert!(
            matches!(projected[0].content, MessageContentValue::Text(ref text) if text == "first exchange settled")
        );
        assert!(
            matches!(projected[1].content, MessageContentValue::Text(ref text) if text == "q-two")
        );
        assert_eq!(
            super::count_anchored_messages(
                &crate::agent::agent_message::conversation_history(&ctx, "anchored", None)
                    .await
                    .expect("history loaded"),
                &records,
            ),
            2
        );
        // Fork re-keys message ids and carries the anchor across with the
        // remapped range; the source keeps its own anchor.
        let forked = fork_session(&ctx, "anchored", None)
            .await
            .expect("fork created");
        let forked_anchors = anchors::list_anchors(&ctx, &forked)
            .await
            .expect("forked anchors listed");
        assert_eq!(forked_anchors.len(), 1);
        assert_ne!(forked_anchors[0].id, anchor.id);
        let forked_history = crate::agent::agent_message::conversation_history(&ctx, &forked, None)
            .await
            .expect("fork history loaded");
        assert_eq!(forked_history.len(), 3);
        assert!(anchors::delete_anchor(&ctx, "anchored", &anchor.id)
            .await
            .expect("anchor deleted"));
        assert!(!anchors::delete_anchor(&ctx, "anchored", &anchor.id)
            .await
            .expect("anchor re-delete"));
        assert_eq!(
            anchors::list_anchors(&ctx, "anchored")
                .await
                .expect("anchors listed")
                .len(),
            0
        );
    }

    #[tokio::test]
    async fn cancel_chat_turn_aborts_the_registered_driver() {
        let (ctx, _mock) = make_ctx(&["answer"]);
        let pending = tokio::spawn(std::future::pending::<()>());
        ctx.execution_tasks
            .register("cancel-me", pending.abort_handle());
        assert!(super::cancel_chat_turn(&ctx, "cancel-me"));
        assert!(!super::cancel_chat_turn(&ctx, "cancel-me"));
    }

    #[tokio::test]
    async fn tree_fork_copies_structure_with_fresh_message_ids() {
        use std::time::Duration;
        let (ctx, _mock) = make_ctx(&["first answer", "second answer"]);
        let tree =
            crate::conversation::store::create_session(&ctx, Some("mock".to_string()), None, None)
                .await
                .expect("tree session created");
        let source_id = tree.session_id.to_string();
        async fn settle(session_id: &str) {
            for _ in 0..400 {
                let idle = crate::conversation::runtime::runtime_for(session_id)
                    .inflight()
                    .is_none();
                if idle {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("tree turn did not settle");
        }
        for text in ["first question", "second question"] {
            crate::conversation::submit_turn(
                Arc::clone(&ctx),
                crate::conversation::TurnRequest {
                    session_id: source_id.clone(),
                    profile_id: Some("mock".to_string()),
                    message: text.to_string(),
                    ..crate::conversation::TurnRequest::default()
                },
            )
            .await
            .expect("turn accepted");
            settle(&source_id).await;
        }
        let forked_id = super::fork_tree_session(&ctx, &source_id, None, None)
            .await
            .expect("tree fork copies");
        assert_ne!(forked_id, source_id);
        let source_tree = crate::conversation::store::require_tree(&ctx, &source_id)
            .await
            .expect("source tree readable");
        let forked_tree = crate::conversation::store::require_tree(&ctx, &forked_id)
            .await
            .expect("forked tree readable");
        assert_eq!(forked_tree.nodes.len(), source_tree.nodes.len());
        assert_eq!(forked_tree.active_leaf, source_tree.active_leaf);
        assert!(
            forked_tree.ops.is_empty(),
            "undo history restarts in the fork"
        );
        let source_messages =
            crate::agent::agent_message::conversation_history(&ctx, &source_id, None)
                .await
                .expect("source messages readable");
        let forked_messages =
            crate::agent::agent_message::conversation_history(&ctx, &forked_id, None)
                .await
                .expect("forked messages readable");
        assert_eq!(forked_messages.len(), source_messages.len());
        let source_ids: std::collections::HashSet<String> =
            source_messages.into_iter().map(|m| m.id).collect();
        for message in &forked_messages {
            assert!(
                !source_ids.contains(&message.id),
                "forked messages are re-keyed"
            );
        }
        let source_bodies: std::collections::HashSet<String> =
            crate::agent::agent_message::conversation_history(&ctx, &source_id, None)
                .await
                .expect("source messages readable")
                .into_iter()
                .map(|m| m.text_content())
                .collect();
        for message in &forked_messages {
            assert!(
                source_bodies.contains(&message.text_content()),
                "forked bodies match the source"
            );
        }
    }

    #[tokio::test]
    async fn a_missing_profile_is_rejected_before_the_model_runs() {
        let (ctx, mock) = make_ctx(&["unused"]);
        let Err(err) = super::stream(
            &ctx,
            ChatTurnParams {
                profile_id: "  ".to_string(),
                generation: None,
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
