use std::collections::HashMap;
use std::sync::Arc;

use wf_core::EventBus;

use crate::entity::AgentLoopEntity;

use super::runner::run_tool;
use super::types::ToolRunCtx;

/// Per-run context backing the `general` tool.
///
/// Holds no reference to the coordinator (no Arc cycle): it snapshots the
/// immutable execution context and the run entity, then routes every inner
/// invocation through the shared `run_tool` pipeline so visibility,
/// approval, checkpoint, failure protection and timeout apply exactly as to
/// direct calls. Tool-call hooks are intentionally excluded: the outer
/// `general` call fires `BEFORE/AFTER_TOOL_CALL` once, inner invocations do
/// not fire separately to avoid double counting one logical batch.
pub struct GeneralToolContext {
    ctx: ToolRunCtx,
    entity: Arc<AgentLoopEntity>,
    event_bus: Option<Arc<EventBus>>,
}

impl GeneralToolContext {
    pub(crate) fn new(
        ctx: ToolRunCtx,
        entity: Arc<AgentLoopEntity>,
        event_bus: Option<Arc<EventBus>>,
    ) -> Self {
        Self {
            ctx,
            entity,
            event_bus,
        }
    }

    /// Workdir used to spill oversized failure detail, so the model can read
    /// it back through the file tools under the same scope.
    fn workdir(&self) -> Option<&str> {
        super::runner::workdir_of(&self.ctx.file_scope)
    }

    /// Validate the inner tool against the run's exposure state using the
    /// same resolution the schema assembly consumes (single decision
    /// source): hidden tools are always rejected, gated (not yet activated)
    /// tools are rejected, and anything outside the resolved visible or
    /// discoverable buckets is rejected. The `general` tool itself cannot be
    /// invoked through `general` (recursion guard). Runtime blocks are
    /// enforced by the shared pipeline.
    async fn check_inner_tool_allowed(&self, tool_name: &str) -> Result<(), String> {
        if tool_name == wf_tools::general::GENERAL_TOOL_NAME {
            return Err(format!(
                "Tool '{}' cannot be invoked through the general tool; call the target tool directly",
                tool_name
            ));
        }
        // The hidden blocklist is the strongest exposure layer (mirrors
        // `effective_exposure`): a hidden tool is rejected even when it is
        // outside the available pool, which the pooled resolution below
        // filters out entirely.
        if self
            .entity
            .hidden_tool_names()
            .contains(&tool_name.to_string())
        {
            return Err(format!(
                "Tool '{}' is not callable in this execution",
                tool_name
            ));
        }
        let activated_tools = {
            let state = self.entity.state.read().await;
            state.tool_discovery().activated_tools.clone()
        };
        let skill_cap = wf_tools::skill_tool_cap(&self.entity.id().to_string());
        let resolution = wf_tools::resolve_tool_exposure(wf_tools::ExposureInput {
            registry: self.ctx.registry.as_ref(),
            available: self.entity.available_pool(),
            initial_names: self.entity.initial_tool_names(),
            discoverable_names: self.entity.discoverable_tool_names(),
            hidden_names: self.entity.hidden_tool_names(),
            enable_general_tool: self.entity.enable_general_tool(),
            activated_tools: &activated_tools,
            exposure_overrides: &self.entity.exposure_overrides().iter().cloned().collect(),
            tool_cap: skill_cap.as_ref(),
        });
        if resolution.hidden.iter().any(|t| t.name == tool_name) {
            return Err(format!(
                "Tool '{}' is not callable in this execution",
                tool_name
            ));
        }
        if resolution.gated.iter().any(|t| t.name == tool_name) {
            return Err(format!(
                "Tool '{}' is not activated yet; wait until it is explicitly enabled",
                tool_name
            ));
        }
        if !wf_tools::is_tool_callable(&resolution, tool_name) {
            return Err(format!(
                "Tool '{}' is not in the available tool set",
                tool_name
            ));
        }
        Ok(())
    }

    /// Re-run the shared approval gate for one inner call so tools reached
    /// through the discoverable path face the same approval strength as
    /// direct calls. Returns the (possibly parameter-edited) call to
    /// execute; approval denials are returned as errors so the proxy
    /// surfaces them per inner call instead of executing.
    async fn approve_inner(
        &self,
        call: &wf_types::message::LlmToolCall,
    ) -> Result<wf_types::message::LlmToolCall, String> {
        use super::approval::ToolApprovalGate;
        use super::types::ApprovalOutcome;

        if self.ctx.approval_options.is_none() && self.ctx.approval_handler.is_none() {
            return Ok(call.clone());
        }
        let gate = ToolApprovalGate::new(
            self.ctx.approval_options.clone(),
            self.ctx.approval_handler.clone(),
        );
        let outcomes = gate
            .approve_tool_calls(&self.entity, std::slice::from_ref(call), &self.ctx.registry)
            .await;
        match outcomes.into_iter().next() {
            Some(ApprovalOutcome::Execute { edited_parameters }) => {
                let mut approved = call.clone();
                if let Some(edited) = edited_parameters {
                    approved.function.arguments =
                        serde_json::to_string(&edited).unwrap_or(approved.function.arguments);
                }
                Ok(approved)
            }
            Some(ApprovalOutcome::Rejected { reason }) => Err(reason),
            None => Err("internal: missing approval outcome".to_string()),
        }
    }

    /// Execute one inner invocation through the shared pipeline and return
    /// its result value. Per-call failures (exposure denial, approval
    /// rejection, execution error) surface as `{"error": reason}` values so
    /// a batch behaves like direct-call batches: every call yields exactly
    /// one result and failures never swallow their siblings.
    async fn invoke_inner(&self, call: &wf_types::message::LlmToolCall) -> serde_json::Value {
        let tool_name = call.function.name.clone();
        if let Err(reason) = self.check_inner_tool_allowed(&tool_name).await {
            return serde_json::json!({"error": reason});
        }
        let call = match self.approve_inner(call).await {
            Ok(approved) => approved,
            Err(reason) => return serde_json::json!({"error": reason}),
        };

        let started = wf_common::now();
        let is_first_discovery = {
            let mut state = self.entity.state.write().await;
            state
                .tool_discovery_mut()
                .record_general_discovery(&tool_name)
        };

        let outcome = run_tool(&self.ctx, &call, self.entity.id(), &self.entity.state).await;
        let duration_ms = (wf_common::now() - started) as f64;
        // Success comes from the pipeline outcome itself, never from
        // sniffing the payload text (a normal result may mention "error").
        let success = outcome.is_ok();

        if let Some(ref metrics) = self.ctx.metrics {
            metrics
                .tool()
                .record_general_invoke(&tool_name, success, duration_ms);
            if is_first_discovery {
                metrics.tool().record_discovery(&tool_name, "general");
            }
        }

        if is_first_discovery {
            self.emit_discovery_event(&tool_name, "general");
        }

        match outcome {
            Ok(msg) => content_to_value(&msg.content),
            // Failures keep the envelope so a batch item stays attributable
            // to its tool and carries the same shape as a direct call.
            Err(failure) => failure.to_value(self.workdir()),
        }
    }

    fn emit_discovery_event(&self, tool_name: &str, method: &str) {
        let Some(bus) = self.event_bus.as_ref() else {
            return;
        };
        let _ = bus.publish(wf_types::events::BaseEvent {
            id: wf_types::Id::new(),
            r#type: wf_types::events::EventType::NodeCustomEvent,
            timestamp: wf_common::now(),
            workflow_id: None,
            execution_id: Some(self.entity.id().clone()),
            agent_loop_id: Some(self.entity.id().clone()),
            event_name: None,
            metadata: Some(HashMap::from([
                (
                    "event".to_string(),
                    serde_json::Value::String("tool_discovery_state_changed".to_string()),
                ),
                (
                    "tool".to_string(),
                    serde_json::Value::String(tool_name.to_string()),
                ),
                (
                    "method".to_string(),
                    serde_json::Value::String(method.to_string()),
                ),
            ])),
        });
    }
}

/// Convert a tool result message body into a JSON value: JSON payloads keep
/// their native shape, plain text stays a string. Rich blocks keep their text
/// and describe media by type/mime/size instead of embedding base64 payloads
/// in the model-facing batch.
fn content_to_value(content: &wf_types::message::MessageContentValue) -> serde_json::Value {
    match content {
        wf_types::message::MessageContentValue::Text(t) => {
            serde_json::from_str(t).unwrap_or(serde_json::Value::String(t.clone()))
        }
        wf_types::message::MessageContentValue::Rich(blocks) => {
            let mut texts = Vec::new();
            let mut attachments = Vec::new();
            collect_rich_content(blocks, &mut texts, &mut attachments);
            let text = texts.join("\n");
            if attachments.is_empty() {
                serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text))
            } else {
                serde_json::json!({
                    "content": text,
                    "attachments": attachments,
                })
            }
        }
    }
}

fn collect_rich_content(
    blocks: &[wf_types::message::MessageContent],
    texts: &mut Vec<String>,
    attachments: &mut Vec<serde_json::Value>,
) {
    use wf_types::message::{FileSource, MessageContent};
    for block in blocks {
        match block {
            MessageContent::Text { text } => texts.push(text.clone()),
            MessageContent::ToolResult { tool_result } => match &tool_result.blocks {
                Some(inner) if !inner.is_empty() => {
                    collect_rich_content(inner, texts, attachments);
                }
                _ => texts.push(tool_result.content.clone()),
            },
            MessageContent::ImageUrl { image_url } => {
                let bytes =
                    image_url.url.len() + image_url.file_id.as_deref().map(str::len).unwrap_or(0);
                attachments.push(serde_json::json!({
                    "type": "image",
                    "file_id": image_url.file_id.clone(),
                    "bytes": bytes,
                }));
            }
            MessageContent::InputAudio { input_audio } => {
                attachments.push(serde_json::json!({
                    "type": "audio",
                    "format": input_audio.format.clone(),
                    "bytes": input_audio.data.len(),
                }));
            }
            MessageContent::OutputAudio { audio } => {
                attachments.push(serde_json::json!({
                    "type": "audio",
                    "format": audio.format.clone(),
                    "bytes": audio.data.len(),
                }));
            }
            MessageContent::FileInput { file } => {
                let (media_type, bytes) = match &file.source {
                    FileSource::Base64 { media_type, data } => (media_type.clone(), data.len()),
                    FileSource::Url { url } => ("url".to_string(), url.len()),
                    FileSource::FileId { file_id } => ("file_id".to_string(), file_id.len()),
                    FileSource::Content { blocks } => {
                        collect_rich_content(blocks, texts, attachments);
                        continue;
                    }
                };
                let mut attachment = serde_json::json!({
                    "type": "file",
                    "media_type": media_type,
                    "bytes": bytes,
                });
                if let Some(filename) = &file.filename {
                    attachment["filename"] = serde_json::json!(filename);
                }
                attachments.push(attachment);
            }
            MessageContent::Thinking { thinking, .. } => texts.push(thinking.clone()),
            MessageContent::RedactedThinking { .. } => {}
            MessageContent::ToolUse { tool_use } => {
                texts.push(serde_json::to_string(tool_use).unwrap_or_default());
            }
            MessageContent::Native { provider, kind, .. } => attachments.push(serde_json::json!({
                "type": "native",
                "provider": provider.clone(),
                "kind": kind.clone(),
            })),
        }
    }
}

#[async_trait::async_trait]
impl wf_tools::general::GeneralToolInvoker for GeneralToolContext {
    async fn invoke_request(&self, request: &str) -> wf_tools::ToolResult<serde_json::Value> {
        // No stamped outer id on this path (direct handler tests, DevTools
        // one-shots): mint an entity-scoped monotonic key instead of hashing
        // the body, so concurrent identical bodies never share a replay key.
        let outer_id = self.entity.next_general_outer_id();
        self.invoke_request_with_outer(&outer_id, request).await
    }

    async fn invoke_request_with_outer(
        &self,
        outer_call_id: &str,
        request: &str,
    ) -> wf_tools::ToolResult<serde_json::Value> {
        // Explicit per-item errors: the whole body failing parses to the
        // format hint; individual bad items become positioned error values
        // while their siblings still execute.
        let items = match wf_llm::parser::parse_invoke_json_calls_detailed(request) {
            Ok(items) => items,
            Err(_) => return Err(wf_tools::general::build_format_error()),
        };
        if items.is_empty() {
            return Err(wf_tools::general::build_format_error());
        }

        let mut results = Vec::with_capacity(items.len());
        for (index, item) in items.into_iter().enumerate() {
            match item {
                Ok(mut call) => {
                    // Stable inner keys (`outer#index#tool`): checkpoint
                    // replay of this outer call hits the inner result cache
                    // instead of re-executing side effects.
                    call.id = wf_tools::general_history::derive_inner_call_id(
                        outer_call_id,
                        index,
                        &call.function.name,
                    );
                    results.push(self.invoke_inner(&call).await);
                }
                Err(parse_error) => {
                    results.push(serde_json::json!({"error": parse_error.to_string()}));
                }
            }
        }
        if results.len() == 1 {
            Ok(results.remove(0))
        } else {
            Ok(serde_json::Value::Array(results))
        }
    }
}
