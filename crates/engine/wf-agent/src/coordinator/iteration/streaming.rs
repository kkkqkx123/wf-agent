use std::collections::HashMap;

use serde_json::Value;
use wf_execution_shared::middleware::llm::{apply_request, apply_response, text_fingerprint};
use wf_execution_shared::middleware::MiddlewarePurpose;
use wf_execution_shared::types::execution_entity::ExecutionEntity;
use wf_execution_shared::RequestUsage;
use wf_llm::LlmError;
use wf_types::llm::{LlmRequest, MessageStreamEvent};
use wf_types::message::{LlmToolCall, Message};

use super::llm_call::{build_response_summary, llm_call_record, text_of};
use super::AgentIterationCoordinator;
use crate::entity::AgentLoopEntity;
use crate::error::{AgentError, AgentResult};
use crate::hook::AgentHookEmitter;
use crate::stream::AgentStreamEvent;

/// Publish the stream termination event (error vs abort) for the agent loop's
/// streaming LLM path. Consumer-layer publishing keeps wf-llm free of the
/// event bus dependency; the builders live in wf-llm.
fn publish_stream_termination(
    event_bus: Option<&wf_core::EventBus>,
    agent_loop_id: &str,
    profile_id: &str,
    aborted: bool,
    message: &str,
) {
    let Some(bus) = event_bus else { return };
    if aborted {
        let _ = bus.publish(wf_execution_shared::build_llm_stream_aborted_event(
            agent_loop_id,
            Some(agent_loop_id),
            message,
            profile_id,
        ));
    } else {
        let _ = bus.publish(wf_execution_shared::build_llm_stream_error_event(
            agent_loop_id,
            Some(agent_loop_id),
            message,
            profile_id,
        ));
    }
}

impl AgentIterationCoordinator {
    /// Streaming LLM call: forward deltas to the event sink while
    /// aggregating the final message for tool call extraction.
    ///
    /// The call is recorded on the entity state audit trail in every
    /// terminal outcome (success, stream error, abort, missing final
    /// message), so long streams leave a complete audit record.
    pub(super) async fn stream_llm_call(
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
        // Same request helper as the blocking path: a stream that bypassed
        // shaping would silently skip every plugin on half the traffic.
        let shaped = apply_request(
            &self.middleware_chain,
            MiddlewarePurpose::AgentIteration,
            0,
            request,
        )
        .await;
        let request = shaped.0.as_ref();
        // Publish the request event before the stream opens.
        self.emit_llm_requested(entity, request).await;
        let mut stream = match self
            .gateway
            .generate_stream(request, Some(entity.get_abort_signal()))
            .await
        {
            Ok(stream) => stream,
            Err(e) => {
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
        let mut final_message: Option<Message> = None;
        let mut request_usage: Option<RequestUsage> = None;
        let mut stream_stats: Option<wf_types::llm::StreamStats> = None;
        let mut content_parts: Vec<String> = Vec::new();
        let mut failure: Option<LlmError> = None;

        loop {
            let Some(event) = stream.next().await else {
                break;
            };
            match event {
                Ok(MessageStreamEvent::Text(t)) => {
                    content_parts.push(t.text.clone());
                    if let Some(ref sink) = self.event_sink {
                        sink.emit_quiet(
                            entity.id(),
                            AgentStreamEvent::LlmDelta { content: t.text },
                        )
                        .await;
                    }
                }
                Ok(MessageStreamEvent::Stream(chunk)) => {
                    content_parts.push(chunk.content.clone());
                    if let Some(ref sink) = self.event_sink {
                        sink.emit_quiet(
                            entity.id(),
                            AgentStreamEvent::LlmDelta {
                                content: chunk.content,
                            },
                        )
                        .await;
                    }
                }
                Ok(MessageStreamEvent::ReasoningText(reasoning)) => {
                    content_parts.push(reasoning.reasoning.clone());
                    if let Some(ref sink) = self.event_sink {
                        sink.emit_quiet(
                            entity.id(),
                            AgentStreamEvent::ReasoningDelta {
                                content: reasoning.reasoning,
                            },
                        )
                        .await;
                    }
                }
                Ok(MessageStreamEvent::Message(msg)) => {
                    final_message = Some(msg.message);
                }
                Ok(MessageStreamEvent::FinalMessage(msg)) => {
                    stream_stats = msg.stream_stats.clone();
                    let content = text_of(&msg.message.content);
                    final_message = Some(msg.message);
                    content_parts.push(content);
                    if let Some(usage) = msg.usage {
                        request_usage = Some(RequestUsage::from(&usage));
                    }
                }
                Ok(MessageStreamEvent::Usage(u)) => {
                    // Merge mid-stream usage deltas into the current request
                    let usage = RequestUsage::from(&u.usage);
                    match &mut request_usage {
                        Some(acc) => {
                            acc.merge_non_zero(&usage);
                        }
                        None => request_usage = Some(usage),
                    }
                }
                Ok(MessageStreamEvent::Error(e)) => {
                    publish_stream_termination(
                        self.event_bus.as_deref(),
                        entity.id(),
                        &request.profile_id,
                        false,
                        &e.error,
                    );
                    if LlmError::StreamError(e.error.clone()).is_context_length_exceeded() {
                        self.publish_forced_compression(entity, request).await;
                    }
                    failure = Some(LlmError::StreamError(e.error));
                    break;
                }
                Ok(MessageStreamEvent::Abort(a)) => {
                    publish_stream_termination(
                        self.event_bus.as_deref(),
                        entity.id(),
                        &request.profile_id,
                        true,
                        &a.reason,
                    );
                    failure = Some(LlmError::StreamError(a.reason));
                    break;
                }
                Ok(MessageStreamEvent::End(_))
                | Ok(MessageStreamEvent::Connect(_))
                | Ok(MessageStreamEvent::Start(_))
                | Ok(MessageStreamEvent::InputJson(_))
                | Ok(MessageStreamEvent::ToolCallDelta(_))
                // Refusals travel on their own channel and never mix into
                // the answer text; redacted thinking and annotations are
                // folded into the final message by the accumulator.
                | Ok(MessageStreamEvent::Refusal(_))
                | Ok(MessageStreamEvent::RedactedThinking(_))
                | Ok(MessageStreamEvent::Annotation(_))
                | Ok(MessageStreamEvent::NativeBlock(_))
                // Audio fragments are aggregated into the final message by
                // the accumulator; no per-fragment text delta is emitted.
                | Ok(MessageStreamEvent::Audio(_)) => {}
                Err(e) => {
                    publish_stream_termination(
                        self.event_bus.as_deref(),
                        entity.id(),
                        &request.profile_id,
                        wf_execution_shared::is_stream_abort(&e),
                        &e.to_string(),
                    );
                    if e.is_context_length_exceeded() {
                        self.publish_forced_compression(entity, request).await;
                    }
                    failure = Some(e);
                    break;
                }
            }
        }

        if let Some(error) = failure {
            self.persist_llm_call(
                entity,
                request,
                llm_call_record(
                    request,
                    started_at,
                    None,
                    None,
                    None,
                    stream_stats.clone(),
                    Some(error.to_string()),
                ),
            )
            .await;
            return Err(AgentError::LlmError(error));
        }

        let Some(assistant_msg) = final_message else {
            let message = "stream ended without a final message".to_string();
            self.persist_llm_call(
                entity,
                request,
                llm_call_record(
                    request,
                    started_at,
                    None,
                    None,
                    None,
                    stream_stats.clone(),
                    Some(message.clone()),
                ),
            )
            .await;
            return Err(AgentError::LlmError(LlmError::StreamError(message)));
        };

        // Surface cumulative token usage for the run (status line `tokens · cost`).
        // `request_usage` is already merged across mid-stream deltas above.
        if let Some(usage) = &request_usage {
            if let Some(ref sink) = self.event_sink {
                sink.emit_quiet(
                    entity.id(),
                    AgentStreamEvent::Usage {
                        prompt_tokens: usage.prompt_tokens,
                        completion_tokens: usage.completion_tokens,
                        cost: usage.total_cost,
                        reasoning_tokens: usage.reasoning_tokens,
                        cache_read_tokens: usage.cache_read_tokens,
                        cache_write_tokens: usage.cache_write_tokens,
                        total_tokens: Some(usage.total_tokens).filter(|total| *total > 0),
                    },
                )
                .await;
            }
        }

        // Response shaping mirrors the blocking path; only the assistant
        // text is rewritable, the accumulated tool calls stay as streamed.
        // Delta events already left this function, so the shaped text wins
        // for everything downstream (message, history, audit) while the
        // consumer has seen the raw stream — a documented property of
        // shaping a stream, not a bug.
        let raw_text = text_of(&assistant_msg.content);
        let meta = wf_execution_shared::middleware::llm::LlmResponseMeta {
            model: None,
            prompt_tokens: request_usage.as_ref().map(|usage| usage.prompt_tokens),
            completion_tokens: request_usage.as_ref().map(|usage| usage.completion_tokens),
            raw_text_hash: text_fingerprint(&raw_text),
        };
        let (assistant_msg, _) = apply_response(
            &self.middleware_chain,
            MiddlewarePurpose::AgentIteration,
            0,
            assistant_msg,
            &meta,
        )
        .await;

        let content = text_of(&assistant_msg.content);
        let response_summary = build_response_summary(
            &content,
            assistant_msg.tool_calls.as_deref().unwrap_or_default(),
            None,
        );
        self.persist_llm_call(
            entity,
            request,
            llm_call_record(
                request,
                started_at,
                None,
                Some(response_summary),
                request_usage.as_ref(),
                stream_stats.clone(),
                None,
            ),
        )
        .await;
        Ok((assistant_msg, Some(content), None, request_usage))
    }

    /// Streaming tool execution: run each call sequentially and forward
    /// ToolStart/ToolEnd lifecycle events. Every call passes the exposure
    /// and approval gates first (same pipeline as the sequential executor),
    /// then the tool-call hooks (`BEFORE_TOOL_CALL` gate plus `AFTER_TOOL_CALL`
    /// observation) with strategy-gated checkpoints, so a denied call surfaces
    /// as a failed ToolEnd without executing. Approval rejections never fire
    /// hooks, matching the sequential path.
    pub(super) async fn execute_tool_calls_streaming(
        &self,
        entity: &AgentLoopEntity,
        tool_calls: &[LlmToolCall],
    ) -> AgentResult<Vec<Message>> {
        let mut tool_messages = Vec::with_capacity(tool_calls.len());
        for tc in tool_calls {
            if let Some(ref sink) = self.event_sink {
                sink.emit(
                    entity.id(),
                    AgentStreamEvent::ToolStart {
                        tool_call_id: tc.id.clone(),
                        tool_name: tc.function.name.clone(),
                    },
                )
                .await?;
            }

            let effective_tc = match self
                .tool_coordinator
                .approve_single_for_stream(entity, tc)
                .await
            {
                Err(err) => {
                    let (rejection, reason) = *err;
                    let failure = Some(reason);
                    // The gate already rendered the rejection through the
                    // failure envelope, so the class travels on its metadata
                    // instead of being re-derived from the text here.
                    let error_code = rejection
                        .metadata
                        .as_ref()
                        .and_then(|metadata| {
                            metadata.get(wf_tools::tool_failure::ERROR_CODE_METADATA_KEY)
                        })
                        .and_then(|value| value.as_str())
                        .map(str::to_string);
                    let result_text = text_of(&rejection.content);
                    if let Some(ref sink) = self.event_sink {
                        sink.emit(
                            entity.id(),
                            AgentStreamEvent::ToolEnd {
                                tool_call_id: tc.id.clone(),
                                tool_name: tc.function.name.clone(),
                                success: false,
                                result: result_text.clone(),
                                error: failure,
                                error_code,
                                display: Some(wf_tools::predefined::display::display_for(
                                    Some(tc.function.name.as_str()),
                                    Some(tc.function.arguments.as_str()),
                                    &result_text,
                                )),
                                background: wf_tools::predefined::display::background_marker_for(
                                    Some(tc.function.name.as_str()),
                                    &result_text,
                                ),
                                // Approval rejections never reach the audit
                                // trail, so no spill coordinates exist.
                                spill_ref: None,
                            },
                        )
                        .await?;
                    }
                    tool_messages.push(rejection);
                    continue;
                }
                Ok(effective) => effective,
            };

            let hook_data = stream_hook_data(&effective_tc);
            let before = AgentHookEmitter::fire_agent_point_with_checkpoint(
                entity,
                "BEFORE_TOOL_CALL",
                hook_data.clone(),
                self.hook_handler_registry.as_deref(),
                self.event_bus.as_deref(),
                self.checkpoint.as_deref(),
            )
            .await;
            if let Some(reason) = before.gate_rejection_detail() {
                let msg = self
                    .tool_coordinator
                    .build_rejection_message(&effective_tc, &reason);
                let mut after_data = hook_data;
                after_data.insert("error".to_string(), Value::String(reason.clone()));
                after_data.insert(
                    "rejection_source".to_string(),
                    Value::String("hook_veto".to_string()),
                );
                AgentHookEmitter::fire_agent_point_with_checkpoint(
                    entity,
                    "AFTER_TOOL_CALL",
                    after_data,
                    self.hook_handler_registry.as_deref(),
                    self.event_bus.as_deref(),
                    self.checkpoint.as_deref(),
                )
                .await;
                let error_code = msg
                    .metadata
                    .as_ref()
                    .and_then(|metadata| {
                        metadata.get(wf_tools::tool_failure::ERROR_CODE_METADATA_KEY)
                    })
                    .and_then(|value| value.as_str())
                    .map(str::to_string);
                let result_text = text_of(&msg.content);
                if let Some(ref sink) = self.event_sink {
                    sink.emit(
                        entity.id(),
                        AgentStreamEvent::ToolEnd {
                            tool_call_id: effective_tc.id.clone(),
                            tool_name: effective_tc.function.name.clone(),
                            success: false,
                            result: result_text.clone(),
                            error: Some(reason),
                            error_code,
                            display: Some(wf_tools::predefined::display::display_for(
                                Some(effective_tc.function.name.as_str()),
                                Some(effective_tc.function.arguments.as_str()),
                                &result_text,
                            )),
                            background: wf_tools::predefined::display::background_marker_for(
                                Some(effective_tc.function.name.as_str()),
                                &result_text,
                            ),
                            // Hook vetoes never reach the audit trail.
                            spill_ref: None,
                        },
                    )
                    .await?;
                }
                tool_messages.push(msg);
                continue;
            }

            let (msg, error) = self
                .tool_coordinator
                .execute_single_tool_for_stream(entity, &effective_tc)
                .await;
            AgentHookEmitter::fire_agent_point_with_checkpoint(
                entity,
                "AFTER_TOOL_CALL",
                hook_data,
                self.hook_handler_registry.as_deref(),
                self.event_bus.as_deref(),
                self.checkpoint.as_deref(),
            )
            .await;
            let error_code = error
                .as_ref()
                .map(|failure| failure.code.as_str().to_string());
            let failure = error.map(|failure| failure.message.clone());
            let result_text = text_of(&msg.content);
            let spill_ref = spill_ref_for(entity, &effective_tc.id).await;

            if let Some(ref sink) = self.event_sink {
                sink.emit(
                    entity.id(),
                    AgentStreamEvent::ToolEnd {
                        tool_call_id: effective_tc.id.clone(),
                        tool_name: effective_tc.function.name.clone(),
                        success: failure.is_none(),
                        result: result_text.clone(),
                        error: failure,
                        error_code,
                        display: Some(wf_tools::predefined::display::display_for(
                            Some(effective_tc.function.name.as_str()),
                            Some(effective_tc.function.arguments.as_str()),
                            &result_text,
                        )),
                        background: wf_tools::predefined::display::background_marker_for(
                            Some(effective_tc.function.name.as_str()),
                            &result_text,
                        ),
                        spill_ref,
                    },
                )
                .await?;
            }
            tool_messages.push(compact_background_history_message(
                &effective_tc.function.name,
                msg,
            ));
        }
        Ok(tool_messages)
    }
}

/// Keep the full background result in the stream event for UI rendering
/// while storing only the session linkage in LLM history, so background
/// outputs never pollute the model context. Non-background results pass
/// through unchanged.
fn compact_background_history_message(tool_name: &str, mut msg: Message) -> Message {
    let wf_types::message::MessageContentValue::Text(text) = &msg.content else {
        return msg;
    };
    if let Some(compact) = wf_tools::predefined::display::model_result_for(Some(tool_name), text) {
        msg.content = wf_types::message::MessageContentValue::Text(compact);
    }
    msg
}

/// Authoritative spill coordinates for one executed call, resolved from
/// the audit trail the runner appended during execution. The position
/// inside the iteration record is exactly the index the spill endpoint
/// reads back, so stream order can never shift the address. Calls that
/// never reached the audit append (gate rejections inside the runner)
/// and calls whose overflow was not retained resolve to `None`.
async fn spill_ref_for(
    entity: &AgentLoopEntity,
    tool_call_id: &str,
) -> Option<wf_types::tool::ToolSpillRef> {
    let state = entity.state.read().await;
    for record in state.iteration_history().iter().rev() {
        let Some(index) = record
            .tool_calls
            .iter()
            .position(|call| call.tool_call_id.as_deref() == Some(tool_call_id))
        else {
            continue;
        };
        let call = &record.tool_calls[index];
        return spill_retained(call).then_some(wf_types::tool::ToolSpillRef {
            iteration: record.iteration,
            index,
        });
    }
    None
}

/// Whether one audit record's overflow can be fetched through the spill
/// endpoint: a retained local spill path, or a remote pointer kept in
/// the result payload. Mirrors the endpoint's own resolution criteria.
fn spill_retained(call: &crate::state::ToolCallRecord) -> bool {
    if call
        .spill
        .output_path
        .as_deref()
        .is_some_and(|path| !path.is_empty())
    {
        return true;
    }
    let Some(object) = call.result.as_ref().and_then(|value| value.as_object()) else {
        return false;
    };
    object.get("remote").and_then(|value| value.as_bool()) == Some(true)
        && object.get("truncated").and_then(|value| value.as_bool()) == Some(true)
        && ["output_path", "outputPath"].iter().any(|key| {
            object
                .get(*key)
                .and_then(|value| value.as_str())
                .is_some_and(|path| !path.is_empty())
        })
}

/// Hook payload for one streaming tool call. Mirrors the sequential tool
/// path payload so trigger conditions observe one vocabulary.
fn stream_hook_data(tc: &LlmToolCall) -> HashMap<String, Value> {
    let mut data = HashMap::new();
    data.insert("tool_call_id".to_string(), Value::String(tc.id.clone()));
    data.insert(
        "tool_name".to_string(),
        Value::String(tc.function.name.clone()),
    );
    data.insert(
        "tool_arguments".to_string(),
        Value::String(tc.function.arguments.clone()),
    );
    data
}
