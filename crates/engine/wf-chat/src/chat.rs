//! Tool-free multi-turn chat over a caller-owned session.
//!
//! The light primitive between a stateless single generation and the full
//! agent loop: the caller owns the session, each turn appends the user text
//! and records the assistant message of the generation. There is no tool
//! execution, no checkpointing, no approval, no event publishing and no
//! execution-record persistence. The request template carries no tools
//! field, so a tool-carrying chat request cannot be constructed.
//!
//! Compression policy: unbounded with manual reset by default. This session
//! never emits a compression signal and never runs a summary workflow:
//! history grows until the caller resets it or moves it to another profile.
//! Callers that opt into a bounded context via `configure_budgets` get a
//! synchronous overflow handling on request assembly: tail truncation by
//! default, or one shared single-shot summary when the caller opts into
//! the summarize strategy.

use wf_llm::{message_builder::user_text, LlmGateway};
use wf_types::llm::{LlmGenerationParams, LlmRequest, LlmResult, TokenUsageStats};
use wf_types::message::{Message, UserImageInput};

use wf_execution_shared::conversation_session::ConversationSession;
use wf_execution_shared::error::{ExecutionSharedError, ExecutionSharedResult};

/// Per-round request template for a chat session. Intentionally mirrors
/// only the tool-free subset of a generation request.
#[derive(Debug, Clone, Default)]
pub struct ChatTemplate {
    pub profile_id: String,
    pub parameters: Option<serde_json::Value>,
    pub generation: Option<LlmGenerationParams>,
    /// Profile-level token-estimation coefficients applied to requests built
    /// from this template.
    pub token_estimation: Option<wf_types::llm::TokenEstimationConfig>,
}

/// Compression policy of [`ChatSession`]: unbounded history with manual
/// reset. The session performs no budget gating and no summarization; the
/// value names the contract so callers never assume an implicit guard.
pub const CHAT_COMPRESSION_POLICY: &str = "unbounded-manual-reset";
/// Opt-in bounded policy: same append-only history, but the read
/// projection is truncated to its recent tail once a caller configures a
/// window. No summary workflow runs here; the summarize overflow strategy
/// reuses the shared single-shot summarizer instead.
pub const CHAT_BOUNDED_TAIL_POLICY: &str = "bounded-tail-truncate";

/// Overflow handling of a bounded [`ChatSession`]. Truncate keeps the
/// fitting tail and drops nothing from history; Summarize compresses the
/// overflow with one shared single-shot summary call. Unbounded sessions
/// ignore it; the default keeps the historical truncate-only behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverflowStrategy {
    #[default]
    Truncate,
    Summarize,
}

/// Tool-free request over an explicit message list.
///
/// The tree driver collects the projected path into a plain list and calls
/// here directly, without instantiating a temporary session for the unused
/// usage and projection bookkeeping. `tools` stays `None`.
///
/// Budget boundary: this entry performs no budget gating and emits no
/// compression signal. The projected path is the bound; over-long paths are
/// the caller's responsibility.
pub fn tool_free_request(
    template: &ChatTemplate,
    messages: Vec<Message>,
    execution_id: Option<&str>,
) -> LlmRequest {
    LlmRequest {
        request_limits: None,
        generation: template.generation.clone(),
        execution_id: execution_id.map(str::to_string),
        token_estimation: template.token_estimation.clone(),
        ..wf_types::llm::new_llm_request(template.profile_id.clone(), messages)
    }
}

/// Caller-owned multi-turn chat session. All state lives here; nothing is
/// shared with the agent loop or the checkpoint machinery.
///
/// The session follows [`CHAT_COMPRESSION_POLICY`] while unbounded: every
/// turn appends to the history and the projected view stays full. Growth is
/// unbounded by design; call [`ChatSession::reset`] to drop the history.
/// After [`ChatSession::configure_budgets`] the session follows
/// [`CHAT_BOUNDED_TAIL_POLICY`]: request assembly narrows the read
/// projection to the largest fitting tail, history stays complete. The
/// summarize overflow strategy compresses instead of truncating; see
/// [`ChatSession::set_overflow_strategy`] and [`ChatSession::summarize_to_fit`]
pub struct ChatSession {
    template: ChatTemplate,
    conversation: ConversationSession,
    overflow: OverflowStrategy,
    /// Recent messages kept verbatim beside a fresh summary. Derived from
    /// the shared compaction tuning at budget configuration time.
    summary_tail: usize,
}

impl ChatSession {
    pub fn new(profile_id: String) -> Self {
        Self::with_template(ChatTemplate {
            profile_id,
            parameters: None,
            generation: None,
            token_estimation: None,
        })
    }

    pub fn with_template(template: ChatTemplate) -> Self {
        let frozen = template.token_estimation.clone();
        let mut session = Self {
            template,
            conversation: ConversationSession::new(),
            overflow: OverflowStrategy::Truncate,
            summary_tail: wf_execution_shared::RECENT_RAW_TURNS_DEFAULT.saturating_mul(2),
        };
        // The template's estimation config is the session scale from the
        // first message on, matching the agent loop-entry freeze.
        session.conversation.freeze_estimator(frozen.as_ref());
        session
    }

    /// Overflow handling used once the session is bounded. Defaults to
    /// truncate-only; opt into the summarize strategy for a synchronous
    /// shared single-shot summary instead of silent tail drops.
    pub fn set_overflow_strategy(&mut self, strategy: OverflowStrategy) {
        self.overflow = strategy;
    }

    /// Current overflow handling of this session.
    pub fn overflow_strategy(&self) -> OverflowStrategy {
        self.overflow
    }

    pub fn template(&self) -> &ChatTemplate {
        &self.template
    }

    /// Compression policy this session follows. Unconfigured sessions keep
    /// [`CHAT_COMPRESSION_POLICY`]; configuring a compaction window opts
    /// into [`CHAT_BOUNDED_TAIL_POLICY`]. Queryable so callers can assert
    /// the contract instead of probing for a guard that never fires.
    pub fn compression_policy(&self) -> &'static str {
        if self.conversation.compaction_window() > 0 {
            CHAT_BOUNDED_TAIL_POLICY
        } else {
            CHAT_COMPRESSION_POLICY
        }
    }

    /// Opt into bounded reads: derive thresholds from the model window and
    /// store the per-request budget. Reuses the shared compaction tuning
    /// instead of growing a chat-local threshold table. Zero disables.
    pub fn configure_budgets(
        &mut self,
        window_tokens: u64,
        context_limit: u64,
        limits: &wf_types::config::limits::CompactionLimits,
    ) {
        self.conversation
            .freeze_estimator(self.template.token_estimation.as_ref());
        self.conversation
            .set_compaction_window(window_tokens, limits);
        self.conversation.set_context_limit(context_limit);
        self.summary_tail = limits
            .recent_raw_turns
            .unwrap_or(wf_execution_shared::RECENT_RAW_TURNS_DEFAULT)
            .saturating_mul(2)
            .max(1);
    }

    /// Token estimate of the current read projection.
    pub fn hot_estimate(&self) -> u64 {
        self.conversation.view_token_estimate()
    }

    /// Whether the current projection exceeds the configured budget.
    /// Unconfigured sessions never exceed by definition.
    pub fn is_over_budget(&self) -> bool {
        let limit = self.conversation.context_limit();
        limit > 0 && self.hot_estimate() > limit
    }

    /// Narrow the read projection to its recent tail, preserving history.
    /// The caller decides the tail depth; history stays replayable.
    /// Returns the number of messages hidden from the read projection.
    pub fn truncate_view_to_tail(&mut self, last_n: usize) -> usize {
        self.conversation.truncate_view_to_tail(last_n)
    }

    /// Narrow the read projection until it fits the configured budget.
    /// No-op for unbounded sessions. History stays complete; only the
    /// read projection narrows. Returns the number of messages hidden
    /// from the read projection (zero means the view did not change).
    pub fn ensure_within_budget(&mut self) -> usize {
        let limit = self.conversation.context_limit();
        if limit == 0 {
            return 0;
        }
        if self.conversation.history().is_empty() {
            return 0;
        }
        if self.conversation.view_token_estimate() <= limit {
            return 0;
        }
        let bounded = wf_execution_shared::message_ops::fitting_tail_len(
            self.conversation.history(),
            limit,
            self.conversation.estimator(),
        );
        if bounded >= self.conversation.view_messages().len() {
            return 0;
        }
        self.conversation.truncate_view_to_tail(bounded)
    }

    /// Current read projection for persistence alongside history.
    pub fn snapshot_view(&self) -> wf_types::message::MessageView {
        self.conversation.active_view().clone()
    }

    /// Restore history with an explicit view. View-unaware callers keep
    /// using [`ChatSession::restore`], which preserves the full view.
    pub fn restore_with_view(
        &mut self,
        messages: Vec<Message>,
        view: wf_types::message::MessageView,
    ) {
        self.conversation.restore_history(messages, view);
    }

    /// Seed the session with an existing conversation, e.g. the messages a
    /// persisted session was restored from. The seeded messages become the
    /// history the next turn continues.
    pub fn restore(&mut self, messages: Vec<Message>) {
        for message in messages {
            self.conversation.add_message(message);
        }
    }

    /// Append the user turn and build the tool-free request for it.
    ///
    /// Fails on blank text (unless images ride along), on invalid image
    /// payloads and on a missing profile id. The request carries no
    /// tools, so the model cannot call back into the host.
    pub fn begin_turn(
        &mut self,
        text: &str,
        images: &[UserImageInput],
        execution_id: Option<&str>,
    ) -> ExecutionSharedResult<LlmRequest> {
        self.push_user_turn(text, images)?;
        Ok(self.build_request(execution_id))
    }

    /// Validate and append the user turn without building a request.
    /// Shared by the request-building turn and the summarizing send path
    /// so validation never drifts between the two.
    fn push_user_turn(
        &mut self,
        text: &str,
        images: &[UserImageInput],
    ) -> ExecutionSharedResult<()> {
        if text.trim().is_empty() && images.is_empty() {
            return Err(ExecutionSharedError::Internal(
                "chat turn requires non-empty text".to_string(),
            ));
        }
        if let Err(reason) = wf_types::message::validate_user_images(images) {
            return Err(ExecutionSharedError::Internal(format!(
                "chat turn carries invalid images: {reason}"
            )));
        }
        if self.template.profile_id.is_empty() {
            return Err(ExecutionSharedError::Internal(
                "chat turn requires a profile id".to_string(),
            ));
        }
        let content =
            wf_types::message::user_content(text, images).expect("turn carries text or images");
        let mut turn = user_text("");
        turn.content = content;
        self.conversation.add_message(turn);
        Ok(())
    }

    /// Compress the overflow with one shared single-shot summary when the
    /// read projection exceeds the configured budget. History stays
    /// complete; the view narrows to the summary plus the recent tail.
    /// Returns the number of messages hidden from the read projection.
    /// No-op for unbounded sessions and fitting projections. Summarizes at
    /// most one budget window past the tail; older content is dropped like
    /// truncation would drop it. Failures propagate so the caller decides
    /// the fallback.
    pub async fn summarize_to_fit(
        &mut self,
        gateway: &LlmGateway,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> ExecutionSharedResult<usize> {
        let limit = self.conversation.context_limit();
        if limit == 0 || self.conversation.history().is_empty() {
            return Ok(0);
        }
        if self.conversation.view_token_estimate() <= limit {
            return Ok(0);
        }
        if self.template.profile_id.trim().is_empty() {
            return Err(ExecutionSharedError::Internal(
                "chat summarize requires a profile id".to_string(),
            ));
        }
        let history = self.conversation.history().to_vec();
        let tail_keep = self.summary_tail.min(history.len());
        let older_len = history.len().saturating_sub(tail_keep);
        if older_len == 0 {
            return Ok(self.ensure_within_budget());
        }
        let older = &history[..older_len];
        let input_keep = wf_execution_shared::message_ops::fitting_tail_len(
            older,
            limit,
            self.conversation.estimator(),
        );
        let input = &older[older_len.saturating_sub(input_keep)..];
        let summary =
            wf_execution_shared::summarize_once(gateway, &self.template.profile_id, input, cancel)
                .await?;
        let before = self.conversation.view_messages().len();
        self.conversation
            .compress_with_tail(vec![summary], tail_keep);
        Ok(before.saturating_sub(self.conversation.view_messages().len()))
    }

    /// Build the request for the conversation as it stands, without appending
    /// a user message.
    ///
    /// The tree driver already stored the turn's user message (so the tree can
    /// point at it) and restores it with the rest of the path; this is how it
    /// asks for the generation that answers that stored message.
    pub fn continue_turn(
        &mut self,
        execution_id: Option<&str>,
    ) -> ExecutionSharedResult<LlmRequest> {
        if self.template.profile_id.is_empty() {
            return Err(ExecutionSharedError::Internal(
                "chat turn requires a profile id".to_string(),
            ));
        }
        Ok(self.build_request(execution_id))
    }

    /// Tool-free request over the current projection. `tools` stays `None`, so
    /// a caller cannot smuggle tool definitions into a chat generation.
    /// Bounded sessions truncate to the fitting tail first; unbounded
    /// sessions keep the full projection.
    fn build_request(&mut self, execution_id: Option<&str>) -> LlmRequest {
        self.ensure_within_budget();
        tool_free_request(
            &self.template,
            self.conversation.view_messages(),
            execution_id,
        )
    }

    /// Record the assistant reply produced for the prepared turn.
    ///
    /// Provider-reported token usage is folded into the session when present.
    pub fn record_reply(&mut self, message: Message, usage: Option<&TokenUsageStats>) {
        self.conversation.add_message(message);
        if let Some(usage) = usage {
            self.conversation.update_token_usage(usage);
        }
        self.conversation.finalize_current_request();
    }

    /// Send one user turn and record the assistant reply.
    ///
    /// Fails on blank text or on a missing profile id. Provider-reported
    /// token usage is folded into the session when present. With the
    /// summarize overflow strategy an over-budget projection is compressed
    /// first; a failed summary falls back to tail truncation so the turn
    /// still goes out.
    pub async fn send(
        &mut self,
        gateway: &LlmGateway,
        text: &str,
        execution_id: Option<&str>,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> ExecutionSharedResult<LlmResult> {
        self.push_user_turn(text, &[])?;
        if self.overflow == OverflowStrategy::Summarize {
            if let Err(e) = self.summarize_to_fit(gateway, cancel.clone()).await {
                tracing::warn!("chat summarize failed, falling back to tail truncation: {e}");
                self.ensure_within_budget();
            }
        }
        let request = self.continue_turn(execution_id)?;
        let result = gateway
            .generate(&request, cancel)
            .await
            .map_err(|e| ExecutionSharedError::Internal(format!("chat generation failed: {e}")))?;
        self.record_reply(result.message.clone(), result.usage.as_ref());
        Ok(result)
    }

    /// Move the session to another profile, migrating the history once.
    ///
    /// Staying on the same model is a clone-level no-op; a genuine move
    /// drops foreign thinking signatures and native blocks so the next
    /// provider never sees them. Fails on a blank profile id and leaves
    /// the session untouched.
    pub fn switch_profile(
        &mut self,
        gateway: &LlmGateway,
        new_profile_id: &str,
    ) -> ExecutionSharedResult<()> {
        if new_profile_id.trim().is_empty() {
            return Err(ExecutionSharedError::Internal(
                "profile switch requires a non-empty profile id".to_string(),
            ));
        }
        let supports_image = gateway
            .profile_registry()
            .get(new_profile_id)
            .and_then(|profile| {
                let definition = profile
                    .provider_id
                    .as_deref()
                    .and_then(|id| gateway.provider_registry().get(id));
                let namespace = match profile.provider_id.as_deref() {
                    Some(id) => wf_llm::resolve_litellm_namespace(
                        id,
                        definition.as_ref().and_then(wf_llm::custom_litellm_of),
                    ),
                    None => None,
                };
                wf_llm::model_metadata_for_namespace(namespace, &profile.model)
            })
            .map(|metadata| metadata.supports_image())
            .unwrap_or(true);
        let migrated = gateway
            .migrate_history_for_profile_with_image_support(
                self.conversation.history(),
                Some(self.template.profile_id.as_str()),
                new_profile_id,
                supports_image,
            )
            .map_err(|err| {
                ExecutionSharedError::Internal(format!(
                    "profile switch history migration failed: {err}"
                ))
            })?;
        let view = self.conversation.active_view().clone();
        self.conversation.restore_history(migrated, view);
        self.template.profile_id = new_profile_id.to_string();
        Ok(())
    }

    /// Full append-only history of the session.
    pub fn history(&self) -> &[Message] {
        self.conversation.history()
    }

    /// Projected messages actually sent to the model.
    pub fn view_messages(&self) -> Vec<Message> {
        self.conversation.view_messages()
    }

    /// Cumulative token usage reported by the provider across turns.
    pub fn token_usage(&self) -> u64 {
        self.conversation.token_usage()
    }

    /// Drop all history and usage tracking.
    pub fn reset(&mut self) {
        self.conversation.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_types::llm::LlmFormat;

    fn mock_profile(id: &str) -> wf_types::llm::LlmProfile {
        wf_types::llm::LlmProfile {
            id: id.to_string(),
            name: id.to_string(),
            format: LlmFormat::OpenaiChat,
            provider_id: None,
            model: "mock-model".to_string(),
            supported_thinking_levels: Vec::new(),
            api_key: Some("sk-test".into()),
            base_url: None,
            request_limits: None,
            generation: None,
            timeout: None,
            max_retries: None,
            retry_delay: None,
            headers: None,
            tool_call_protocol: None,
            custom_body: None,
            custom_body_enabled: None,
            query_params: None,
            stream_options: None,
            context_window_size: None,
            max_output_tokens: None,
            proxy: None,
            no_proxy: None,
            circuit_breaker: None,
            prompt_caching: None,
            token_estimation: None,
            metadata: None,
            auth: None,
            compat: None,
            identity: None,
            transport: None,
            ws: None,
            env: None,
        }
    }

    fn gateway_with_texts(profile: &str, texts: &[&str]) -> LlmGateway {
        let gateway = LlmGateway::new();
        let mock = Arc::new(wf_llm::MockLlmClient::new());
        for text in texts {
            mock.script(wf_llm::LlmResponseSpec::text(*text));
        }
        gateway.register_mock(profile, mock);
        gateway.register_profile(mock_profile(profile)).unwrap();
        gateway
    }

    #[tokio::test]
    async fn consecutive_turns_accumulate_history_in_order() {
        let gateway = gateway_with_texts("mock-chat", &["first", "second"]);
        let mut session = ChatSession::new("mock-chat".to_string());

        let first = session.send(&gateway, "hello", None, None).await.unwrap();
        assert_eq!(first.content.as_deref(), Some("first"));
        assert_eq!(session.history().len(), 2);

        let second = session
            .send(&gateway, "again", Some("exec-chat"), None)
            .await
            .unwrap();
        assert_eq!(second.content.as_deref(), Some("second"));
        assert_eq!(session.history().len(), 4);
        assert_eq!(session.view_messages().len(), 4);
        let recorded = session.history()[3].clone();
        assert_eq!(recorded, second.message);
    }

    #[tokio::test]
    async fn blank_text_is_rejected_without_recording() {
        let gateway = gateway_with_texts("mock-chat-blank", &["unused"]);
        let mut session = ChatSession::new("mock-chat-blank".to_string());
        let err = session.send(&gateway, "   ", None, None).await.unwrap_err();
        assert!(err.to_string().contains("non-empty"));
        assert!(session.history().is_empty());
    }

    #[tokio::test]
    async fn missing_profile_is_rejected() {
        let gateway = gateway_with_texts("mock-chat-noprofile", &["unused"]);
        let mut session = ChatSession::new(String::new());
        let err = session
            .send(&gateway, "hello", None, None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("profile id"));
    }

    #[tokio::test]
    async fn reset_clears_history() {
        let gateway = gateway_with_texts("mock-chat-reset", &["reply"]);
        let mut session = ChatSession::new("mock-chat-reset".to_string());
        session.send(&gateway, "hello", None, None).await.unwrap();
        assert_eq!(session.history().len(), 2);
        session.reset();
        assert!(session.history().is_empty());
        assert_eq!(session.token_usage(), 0);
    }

    #[test]
    fn unbounded_policy_is_explicit() {
        let session = ChatSession::new("mock-chat".to_string());
        assert_eq!(session.compression_policy(), CHAT_COMPRESSION_POLICY);
        assert_eq!(CHAT_COMPRESSION_POLICY, "unbounded-manual-reset");
    }

    #[test]
    fn restored_history_continues_the_conversation() {
        let mut session = ChatSession::new("mock-chat".to_string());
        session.restore(vec![user_text("earlier question")]);
        assert_eq!(session.history().len(), 1);
        let request = session
            .begin_turn("next question", &[], None)
            .expect("request");
        assert_eq!(request.messages.len(), 2);
        assert!(request.tools.is_none());
    }

    #[test]
    fn a_turn_never_carries_tools() {
        let mut session = ChatSession::new("mock-chat".to_string());
        let request = session.begin_turn("hello", &[], None).expect("request");
        assert!(request.tools.is_none());
        assert!(request.tool_call_protocol.is_none());
    }

    #[test]
    fn a_textless_image_turn_builds_rich_content() {
        use wf_types::message::{MessageContent, MessageContentValue, UserImageInput};
        let mut session = ChatSession::new("mock-chat".to_string());
        let request = session
            .begin_turn(
                "   ",
                &[UserImageInput::remote("https://example.com/shot.png")],
                None,
            )
            .expect("request");
        let MessageContentValue::Rich(blocks) = &request.messages[0].content else {
            panic!("image turn must be rich");
        };
        assert!(blocks
            .iter()
            .any(|b| matches!(b, MessageContent::ImageUrl { .. })));
    }

    #[test]
    fn switch_profile_rewrites_history_for_the_new_model() {
        use wf_types::message::{MessageContent, MessageContentValue, MessageRole};
        let gateway = LlmGateway::new();
        gateway.register_profile(mock_profile("chat-a")).unwrap();
        let mut other = mock_profile("chat-b");
        other.model = "other-model".to_string();
        gateway.register_profile(other).unwrap();

        let mut session = ChatSession::new("chat-a".to_string());
        session.begin_turn("hello", &[], None).expect("request");
        // Foreign thinking must not survive the move to another model.
        let thinking = wf_types::message::Message {
            id: String::new(),
            role: MessageRole::Assistant,
            content: MessageContentValue::Rich(vec![MessageContent::Thinking {
                thinking: "hmm".to_string(),
                signature: Some("foreign-sig".to_string()),
            }]),
            timestamp: 0,
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        };
        session.restore(vec![thinking]);
        session
            .switch_profile(&gateway, "chat-b")
            .expect("switch must succeed");
        assert_eq!(session.template().profile_id, "chat-b");
        for message in session.history() {
            if let MessageContentValue::Rich(blocks) = &message.content {
                assert!(
                    blocks
                        .iter()
                        .all(|b| !matches!(b, MessageContent::Thinking { .. })),
                    "foreign thinking must not leak"
                );
            }
        }
    }

    #[test]
    fn switch_profile_rejects_blank_ids_without_touching_history() {
        let gateway = LlmGateway::new();
        gateway.register_profile(mock_profile("chat-a")).unwrap();
        let mut session = ChatSession::new("chat-a".to_string());
        session.begin_turn("hello", &[], None).expect("request");
        let before = session.history().to_vec();
        let err = session.switch_profile(&gateway, "   ").unwrap_err();
        assert!(err.to_string().contains("non-empty"));
        assert_eq!(session.history(), before.as_slice());
        assert_eq!(session.template().profile_id, "chat-a");
    }

    #[test]
    fn unbounded_session_never_truncates_on_request() {
        let mut session = ChatSession::new("mock-chat".to_string());
        session.restore(vec![user_text("first"), user_text("second")]);
        assert_eq!(session.ensure_within_budget(), 0);
        let request = session.begin_turn("third", &[], None).expect("request");
        assert_eq!(request.messages.len(), 3);
        assert_eq!(session.history().len(), 3);
    }

    #[test]
    fn bounded_session_truncates_to_fitting_tail_and_keeps_history() {
        let mut session = ChatSession::new("mock-chat".to_string());
        session.restore(vec![
            user_text("alpha"),
            user_text("beta"),
            user_text("gamma"),
        ]);
        let full = session.hot_estimate();
        assert!(full > 0);
        session.configure_budgets(
            100_000,
            1,
            &wf_types::config::limits::CompactionLimits::default(),
        );
        assert!(session.is_over_budget());
        assert!(session.ensure_within_budget() > 0);
        assert_eq!(session.history().len(), 3);
        assert!(session.hot_estimate() <= 1 || session.view_messages().len() == 1);
        assert_eq!(session.compression_policy(), CHAT_BOUNDED_TAIL_POLICY);
    }

    #[test]
    fn overflow_strategy_defaults_to_truncate() {
        let session = ChatSession::new("mock-chat".to_string());
        assert_eq!(session.overflow_strategy(), OverflowStrategy::Truncate);
    }

    #[tokio::test]
    async fn summarize_strategy_compresses_overflow_with_shared_summary() {
        use wf_types::message::MessageContentValue;
        let gateway = gateway_with_texts("mock-chat-sum", &["packed summary", "reply"]);
        let mut session = ChatSession::new("mock-chat-sum".to_string());
        session.configure_budgets(
            100_000,
            1,
            &wf_types::config::limits::CompactionLimits::default(),
        );
        session.set_overflow_strategy(OverflowStrategy::Summarize);
        session.restore(vec![
            user_text("alpha"),
            user_text("beta"),
            user_text("gamma"),
            user_text("delta"),
            user_text("epsilon"),
        ]);
        let result = session
            .send(&gateway, "next question", None, None)
            .await
            .expect("send");
        assert_eq!(result.content.as_deref(), Some("reply"));
        // History is append-only: five restored plus the user turn, the
        // summary and the reply.
        assert_eq!(session.history().len(), 8);
        assert!(session
            .history()
            .iter()
            .any(|m| m.content == MessageContentValue::Text("packed summary".to_string())));
        // The read projection leads with the summary.
        let view = session.view_messages();
        assert_eq!(
            view.first().map(|m| &m.content),
            Some(&MessageContentValue::Text("packed summary".to_string()))
        );
    }

    #[tokio::test]
    async fn summarize_to_fit_reports_missing_service() {
        let gateway = LlmGateway::new();
        let mut session = ChatSession::new("mock-chat-missing".to_string());
        session.configure_budgets(
            100_000,
            1,
            &wf_types::config::limits::CompactionLimits::default(),
        );
        session.restore(vec![
            user_text("alpha"),
            user_text("beta"),
            user_text("gamma"),
            user_text("delta"),
            user_text("epsilon"),
        ]);
        assert!(session.is_over_budget());
        assert!(session.summarize_to_fit(&gateway, None).await.is_err());
    }

    #[tokio::test]
    async fn summarize_strategy_falls_back_to_truncation_on_tiny_history() {
        let gateway = gateway_with_texts("mock-chat-degenerate", &["reply"]);
        let mut session = ChatSession::new("mock-chat-degenerate".to_string());
        session.configure_budgets(
            100_000,
            1,
            &wf_types::config::limits::CompactionLimits::default(),
        );
        session.set_overflow_strategy(OverflowStrategy::Summarize);
        session.restore(vec![user_text("alpha")]);
        // Two messages against a four-message verbatim tail: nothing to
        // summarize, so the turn falls back to tail truncation.
        let result = session
            .send(&gateway, "next", None, None)
            .await
            .expect("send");
        assert_eq!(result.content.as_deref(), Some("reply"));
        assert_eq!(session.view_messages().len(), 1);
    }
}
