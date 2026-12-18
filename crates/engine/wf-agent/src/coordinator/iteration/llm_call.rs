use wf_execution_shared::types::execution_entity::ExecutionEntity;
use wf_execution_shared::RequestUsage;
use wf_types::agent_execution::{
    truncate_summary_preview, LlmCallRecord, LlmMessageSummary, LlmRequestSummary,
    LlmResponseSummary,
};
use wf_types::llm::LlmRequest;
use wf_types::message::{LlmToolCall, Message, MessageContentValue, MessageRole};

use wf_execution_shared::middleware::llm::{apply_request, apply_response, text_fingerprint};
use wf_execution_shared::middleware::MiddlewarePurpose;

use super::AgentIterationCoordinator;
use crate::entity::AgentLoopEntity;
use crate::error::{AgentError, AgentResult};

impl AgentIterationCoordinator {
    /// Publish the LLM_REQUESTED event before the gateway call.
    pub(super) async fn emit_llm_requested(&self, entity: &AgentLoopEntity, request: &LlmRequest) {
        let Some(ref bus) = self.event_bus else {
            return;
        };
        let _ = bus.publish(wf_execution_shared::build_llm_requested_event(
            entity.id(),
            Some(entity.id()),
            &request.profile_id,
            request.messages.len(),
            request.tools.as_ref().map(|tools| tools.len()).unwrap_or(0),
        ));
    }

    /// Single collection point: append the LLM call to the
    /// entity state audit trail and publish the finished/failed event. The
    /// call record carries request/response summaries; the events give the
    /// online timeline the same visibility.
    pub(super) async fn persist_llm_call(
        &self,
        entity: &AgentLoopEntity,
        request: &LlmRequest,
        call: LlmCallRecord,
    ) {
        entity.state.write().await.record_llm_call(call.clone());
        let Some(ref bus) = self.event_bus else {
            return;
        };
        if let Some(error) = &call.error {
            let _ = bus.publish(wf_execution_shared::build_llm_failed_event(
                entity.id(),
                Some(entity.id()),
                error,
                &request.profile_id,
            ));
        } else {
            let _ = bus.publish(wf_execution_shared::build_llm_responded_event(
                entity.id(),
                Some(entity.id()),
                &request.profile_id,
                call.model.as_deref(),
                call.prompt_tokens,
                call.completion_tokens,
            ));
        }
    }

    /// Blocking LLM call: one full gateway round trip with the call recorded
    /// on the audit trail in every terminal outcome (success, provider
    /// rejection, context-length rejection with forced compression).
    pub(super) async fn blocking_llm_call(
        &self,
        entity: &AgentLoopEntity,
        request: &LlmRequest,
    ) -> AgentResult<(
        Message,
        Option<String>,
        Option<String>,
        Option<RequestUsage>,
    )> {
        let started_at = wf_common::now();
        // Plugin request shaping runs before the request event and the
        // gateway call, so the audit trail records what was actually sent.
        let shaped = apply_request(
            &self.middleware_chain,
            MiddlewarePurpose::AgentIteration,
            0,
            request,
        )
        .await;
        let request = shaped.0.as_ref();
        // Publish the request event before the gateway call.
        self.emit_llm_requested(entity, request).await;
        let mut llm_result = match self
            .gateway
            .generate(request, Some(entity.get_abort_signal()))
            .await
        {
            Ok(result) => result,
            Err(e) if e.is_context_length_exceeded() => {
                // The failed call stays on the audit trail.
                self.persist_llm_call(
                    entity,
                    request,
                    llm_call_record(
                        request,
                        started_at,
                        None,
                        None,
                        None,
                        None,
                        Some(e.to_string()),
                    ),
                )
                .await;
                // Without a model window there is nothing to compress
                // against: forcing compression would loop on the same
                // rejection, so the run ends on the budget terminal.
                if entity.conversation().read().await.context_limit() == 0 {
                    return Err(AgentError::ContextBudgetExhausted(format!(
                        "provider rejected the request as over-length with no model \
                         context window to compress against: {e}"
                    )));
                }
                // Safety-net path: the provider rejected the
                // actual request; force a compression event over the
                // real messages so the chain fires even though the
                // estimate undercounted.
                self.publish_forced_compression(entity, request).await;
                return Err(e.into());
            }
            Err(e) => {
                // Record the failed call on the audit trail.
                self.persist_llm_call(
                    entity,
                    request,
                    llm_call_record(
                        request,
                        started_at,
                        None,
                        None,
                        None,
                        None,
                        Some(e.to_string()),
                    ),
                )
                .await;
                return Err(e.into());
            }
        };
        let usage = llm_result
            .usage
            .as_ref()
            .map(wf_execution_shared::RequestUsage::from);
        // Plugin response shaping: only the assistant text is rewritable, so
        // the tool-call list the loop depends on stays intact. The content
        // mirror is refreshed when a rewrite landed, otherwise the audit
        // trail and the returned message would disagree.
        let raw_text = text_of(&llm_result.message.content);
        let meta = wf_execution_shared::middleware::llm::LlmResponseMeta {
            model: (!llm_result.model.is_empty()).then(|| llm_result.model.clone()),
            prompt_tokens: usage.as_ref().map(|usage| usage.prompt_tokens),
            completion_tokens: usage.as_ref().map(|usage| usage.completion_tokens),
            raw_text_hash: text_fingerprint(&raw_text),
        };
        let (reshaped, response_applied) = apply_response(
            &self.middleware_chain,
            MiddlewarePurpose::AgentIteration,
            0,
            llm_result.message.clone(),
            &meta,
        )
        .await;
        if response_applied {
            llm_result.content = Some(text_of(&reshaped.content));
            llm_result.message = reshaped;
        }
        // Record the completed call (request/response summaries).
        let content = text_of(&llm_result.message.content);
        let response_summary = build_response_summary(
            &content,
            llm_result.tool_calls.as_deref().unwrap_or_default(),
            llm_result.finish_reason.clone(),
        );
        let model = if llm_result.model.is_empty() {
            None
        } else {
            Some(llm_result.model.clone())
        };
        self.persist_llm_call(
            entity,
            request,
            llm_call_record(
                request,
                started_at,
                model,
                Some(response_summary),
                usage.as_ref(),
                llm_result.stream_stats.clone(),
                None,
            ),
        )
        .await;
        Ok((
            llm_result.message.clone(),
            llm_result.content.clone(),
            llm_result.finish_reason.clone(),
            usage,
        ))
    }
}

pub(super) fn text_of(content: &MessageContentValue) -> String {
    wf_types::message::text_of_content(content)
}

fn role_str(role: &MessageRole) -> &'static str {
    match role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
    }
}

/// Summarize one message (role + truncated content preview).
fn summarize_message(message: &Message, truncated: &mut bool) -> LlmMessageSummary {
    let (preview, preview_truncated) = truncate_summary_preview(&text_of(&message.content));
    *truncated |= preview_truncated;
    LlmMessageSummary {
        role: role_str(&message.role).to_string(),
        preview,
        truncated: preview_truncated.then_some(true),
    }
}

/// LLM request payload summary with truncation markers.
fn build_request_summary(request: &LlmRequest) -> LlmRequestSummary {
    let mut truncated = false;
    let first_message = request
        .messages
        .first()
        .map(|m| summarize_message(m, &mut truncated));
    let last_message = if request.messages.len() > 1 {
        request
            .messages
            .last()
            .map(|m| summarize_message(m, &mut truncated))
    } else {
        None
    };
    LlmRequestSummary {
        message_count: request.messages.len() as u32,
        first_message,
        last_message,
        tool_count: request
            .tools
            .as_ref()
            .map(|tools| tools.len() as u32)
            .unwrap_or(0),
        parameter_count: request.generation.as_ref().map_or(0, |generation| {
            [
                generation.temperature.is_some(),
                generation.top_p.is_some(),
                generation.top_k.is_some(),
                generation.max_tokens.is_some(),
                generation.max_token_field.is_some(),
                generation.stop.is_some(),
                generation.thinking.is_some(),
                generation.verbosity.is_some(),
                generation.tool_choice.is_some(),
                generation.parallel_tool_calls.is_some(),
                generation.response_format.is_some(),
                generation.service_tier.is_some(),
                generation.store.is_some(),
                generation.user_id.is_some(),
                generation.seed.is_some(),
                generation.frequency_penalty.is_some(),
                generation.presence_penalty.is_some(),
            ]
            .iter()
            .filter(|set| **set)
            .count() as u32
        }),
        thinking_level: request
            .generation
            .as_ref()
            .and_then(|generation| generation.thinking_level())
            .map(|level| level.to_string()),
        truncated: truncated.then_some(true),
    }
}

/// LLM response summary with content preview truncation.
pub(super) fn build_response_summary(
    content: &str,
    tool_calls: &[LlmToolCall],
    finish_reason: Option<String>,
) -> LlmResponseSummary {
    let (preview, truncated) = truncate_summary_preview(content);
    LlmResponseSummary {
        content_preview: if preview.is_empty() {
            None
        } else {
            Some(preview)
        },
        truncated: truncated.then_some(true),
        tool_call_count: tool_calls.len() as u32,
        finish_reason,
    }
}

/// Assemble one LLM call audit record. `seq` is assigned by the
/// state (`AgentLoopState::record_llm_call`). `usage` carries the request's
/// token counts; `stream_stats` carries the provider stream timing (real
/// first-token latency and generation window) for streaming calls. Both are
/// None on error paths.
pub(super) fn llm_call_record(
    request: &LlmRequest,
    started_at: i64,
    model: Option<String>,
    response_summary: Option<LlmResponseSummary>,
    usage: Option<&wf_execution_shared::RequestUsage>,
    stream_stats: Option<wf_types::llm::StreamStats>,
    error: Option<String>,
) -> LlmCallRecord {
    let completed_at = wf_common::now();
    LlmCallRecord {
        seq: 0,
        profile_id: request.profile_id.clone(),
        model,
        request_summary: Some(build_request_summary(request)),
        response_summary,
        prompt_tokens: usage.map(|u| u.prompt_tokens).unwrap_or(0),
        completion_tokens: usage.map(|u| u.completion_tokens).unwrap_or(0),
        started_at,
        completed_at: Some(completed_at),
        duration_ms: completed_at - started_at,
        first_token_ms: stream_stats.as_ref().map(|s| s.time_to_first_chunk),
        generation_ms: stream_stats.as_ref().map(|s| s.stream_duration),
        error,
    }
}
