use std::sync::Arc;

use serde_json::Value;
use std::path::Path;
use wf_agent::VariableBackedVisibilityStore;
use wf_execution_shared::context::NodeExecutionContext;
use wf_execution_shared::middleware::llm::{apply_request, apply_response, text_fingerprint};
use wf_execution_shared::middleware::tool::{apply_arguments, apply_result};
use wf_execution_shared::middleware::MiddlewarePurpose;
use wf_types::message::{LlmToolCall, Message};

use super::events::publish_forced_compression;
use super::messages::tool_result_message;
use crate::error::{WorkflowError, WorkflowResult};
use wf_tools::tool_failure::{ToolFailure, ToolFailureCode};

/// Single LLM call. Returns the model response.
///
/// Safety-net path: when the provider rejects the *actual* request with
/// a context-length-exceeded error (the local estimate undercounted), a
/// forced CONTEXT_COMPRESSION_REQUESTED is published over the real request
/// messages so the compression chain still fires.
///
/// Transport semantics survive as a typed `NodeFailure` category: a provider
/// timeout routes as `TransportTimeout` and a cancellation as
/// `CancelledInterrupted`, so error-branch routing does not have to guess
/// from the message text. Everything else stays a plain handler error and
/// routes as a business failure.
pub async fn call_llm(
    ctx: &NodeExecutionContext,
    gateway: &wf_llm::LlmGateway,
    request: &wf_types::llm::LlmRequest,
) -> WorkflowResult<wf_types::llm::LlmResult> {
    // One helper for every LLM call, so a tool-loop round is shaped exactly
    // like the first round of the same node.
    let shaped = apply_request(
        &ctx.middleware_chain,
        MiddlewarePurpose::WorkflowNode,
        0,
        request,
    )
    .await;
    let request = shaped.0.as_ref();
    match gateway.generate(request, ctx.cancellation.clone()).await {
        Ok(mut result) => {
            let raw_text = result.content.clone().unwrap_or_default();
            let meta = wf_execution_shared::middleware::llm::LlmResponseMeta {
                model: (!result.model.is_empty()).then(|| result.model.clone()),
                prompt_tokens: result.usage.as_ref().map(|usage| usage.prompt_tokens),
                completion_tokens: result.usage.as_ref().map(|usage| usage.completion_tokens),
                raw_text_hash: text_fingerprint(&raw_text),
            };
            let (message, applied) = apply_response(
                &ctx.middleware_chain,
                MiddlewarePurpose::WorkflowNode,
                0,
                result.message.clone(),
                &meta,
            )
            .await;
            if applied {
                result.message = message;
                result.content = Some(super::messages::message_to_text(&result.message));
            }
            Ok(result)
        }
        Err(e) => {
            if e.is_context_length_exceeded() {
                publish_forced_compression(ctx, request).await;
            }
            Err(match e {
                wf_llm::LlmError::Timeout(ms) => WorkflowError::NodeFailure {
                    node_id: ctx.node_id.clone(),
                    category: wf_types::workflow::error_branch::NodeErrorCategory::TransportTimeout,
                    detail: format!("LLM call timed out after {ms}ms"),
                    failure_source: wf_types::workflow::error_branch::NodeFailureSource::Handler,
                },
                wf_llm::LlmError::Cancelled => WorkflowError::NodeFailure {
                    node_id: ctx.node_id.clone(),
                    category:
                        wf_types::workflow::error_branch::NodeErrorCategory::CancelledInterrupted,
                    detail: "LLM call cancelled".to_string(),
                    failure_source: wf_types::workflow::error_branch::NodeFailureSource::Handler,
                },
                other => WorkflowError::Internal(format!("LLM call failed: {other}")),
            })
        }
    }
}

/// Resolve declared tool names against the tool registry.
pub fn resolve_tools(ctx: &NodeExecutionContext) -> WorkflowResult<Vec<wf_types::tool::Tool>> {
    let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
    let Some(names) = config.get("tools").and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };
    let names: Vec<String> = names
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    if names.is_empty() {
        return Ok(Vec::new());
    }

    let registry = ctx.tool_registry.as_ref().ok_or_else(|| {
        WorkflowError::OperationError(
            "LLM node declares tools but no tool registry is available".to_string(),
        )
    })?;

    let mut tools = Vec::new();
    for name in names {
        match registry.get_tool(&name) {
            Some(tool) => tools.push(tool),
            None => {
                return Err(WorkflowError::OperationError(format!(
                    "Tool '{}' declared by LLM node is not registered",
                    name
                )))
            }
        }
    }
    Ok(tools)
}

/// Batch context for one LLM response's tool calls, mirroring the agent
/// gate's batch semantics so parallel calls share one approval view.
pub struct LlmToolCallBatch {
    pub batch_id: String,
    pub index: u32,
    pub total: u32,
    pub pending_queue: Vec<wf_types::interaction::tool_approval::PendingToolCallInfo>,
}

/// Pending-call queue for a response's tool calls, with registry risk levels
/// attached so the approval view matches the agent path.
pub fn pending_queue_for(
    calls: &[LlmToolCall],
    registry: Option<&Arc<wf_tools::registry::ToolRegistry>>,
) -> Vec<wf_types::interaction::tool_approval::PendingToolCallInfo> {
    calls
        .iter()
        .map(|call| {
            let arguments = serde_json::from_str(&call.function.arguments).ok();
            let risk_level = registry
                .and_then(|registry| registry.get_tool(&call.function.name))
                .and_then(|tool| tool.metadata)
                .and_then(|m| m.risk_level);
            wf_types::interaction::tool_approval::PendingToolCallInfo {
                id: call.id.clone(),
                name: call.function.name.clone(),
                arguments,
                risk_level,
            }
        })
        .collect()
}

/// Execute one tool call through the registry, returning a Tool message.
/// File-tool and shell writes are attributed to the same workflow-level
/// actor the script nodes use (`resolve_actor(execution, parent)`), via the
/// handler's file-checkpoint observer. Calls without a manager keep plain
/// tool behavior with no invented attribution.
pub async fn execute_tool_call(
    ctx: &NodeExecutionContext,
    call: &wf_types::message::LlmToolCall,
    file_checkpoint: Option<&wf_checkpoint::FileCheckpointManager>,
    batch: Option<&LlmToolCallBatch>,
) -> Message {
    let workdir = ctx
        .file_scope
        .as_ref()
        .and_then(|scope| scope.workdir.as_deref());
    let tool_name = call.function.name.clone();
    // Plugin argument shaping precedes parsing, the visibility gate and the
    // approval gate below, so every downstream stage sees the arguments that
    // will execute (an approval prompt showing raw arguments while the tool
    // runs shaped ones would be an approval bypass).
    let (shaped_arguments, shaped_applied) = apply_arguments(
        &ctx.middleware_chain,
        wf_execution_shared::middleware::MiddlewarePurpose::WorkflowNode,
        0,
        &tool_name,
        &call.id,
        &call.function.arguments,
    )
    .await;
    let shaped_call;
    let call = if shaped_applied {
        shaped_call = wf_types::message::LlmToolCall {
            function: wf_types::message::LlmFunctionCall {
                name: call.function.name.clone(),
                arguments: shaped_arguments,
            },
            ..call.clone()
        };
        &shaped_call
    } else {
        call
    };
    // Malformed arguments fail the call visibly instead of silently
    // executing the tool with null parameters; an absent argument string
    // legitimately means "no arguments".
    let args: Value = if call.function.arguments.trim().is_empty() {
        Value::Null
    } else {
        match serde_json::from_str(&call.function.arguments) {
            Ok(args) => args,
            Err(e) => {
                return failure_message(
                    call,
                    &tool_name,
                    ToolFailure::new(
                        ToolFailureCode::ParamInvalid,
                        format!("malformed tool arguments: {e}"),
                    )
                    .with_hint("Re-send the call with valid JSON arguments."),
                    workdir,
                )
            }
        }
    };

    // Runtime visibility gate (aligned with the AGENT_LOOP path): tools
    // blocked by TOOL_VISIBILITY nodes are rejected here, before the
    // approval gate, so plain LLM nodes cannot bypass the block. The
    // model-visible schema stays unchanged (KV-cache friendly); blocked
    // calls are intercepted at execution time only.
    let visibility_store = VariableBackedVisibilityStore::new(ctx.variables.clone());
    if visibility_store.is_blocked(&tool_name) {
        return failure_message(
            call,
            &tool_name,
            ToolFailure::new(
                ToolFailureCode::ToolBlocked,
                format!("tool '{tool_name}' is not visible in this execution"),
            )
            .with_hint("Do not retry it; use another tool or ask for activation."),
            workdir,
        );
    }

    let mut tool_ctx =
        wf_tools::executor::trait_def::ToolExecutionContext::new(ctx.execution_id.clone())
            .with_node_id(ctx.node_id.clone())
            .with_lock_owner_id(format!("{}:{}", ctx.execution_id, call.id))
            .with_cancellation(ctx.cancellation.clone());
    // Forward the owning workflow execution as the typed parent link so
    // dispatch tools (`call_agent` / `execute_workflow`) link their
    // children under this workflow instead of re-resolving its id.
    tool_ctx = tool_ctx.with_parent_link(ctx.hierarchy_manager.clone().map(|manager| {
        wf_tools::callback::ParentLink {
            file_scope: ctx.file_scope.clone(),
            execution_id: ctx.execution_id.clone(),
            manager,
            cancellation: ctx.cancellation.clone(),
            tool_call_id: Some(call.id.clone()),
            subagent_tx: None,
        }
    }));
    tool_ctx = tool_ctx.with_file_scope(ctx.file_scope.inner.clone());
    tool_ctx = tool_ctx.with_taint(wf_tools::approval::taint_for_execution(
        &ctx.execution_id.to_string(),
    ));
    // External ACP agents ask permission through the same approval wiring
    // as local tools on this node.
    tool_ctx = tool_ctx.with_acp_permission_decider(wf_execution_shared::acp_permission_decider(
        ctx.tool_approval_options.clone(),
        ctx.tool_approval_handler.clone(),
    ));
    let scope_workdir = ctx
        .file_scope
        .as_ref()
        .and_then(|scope| scope.workdir.clone());
    let effective_checkpoint = scope_workdir
        .as_deref()
        .and_then(|dir| wf_checkpoint::lookup_workspace_checkpoint_manager(Path::new(dir)))
        .or_else(|| file_checkpoint.cloned());
    if let Some(manager) = effective_checkpoint.as_ref() {
        let closed = ctx.file_scope.as_ref().is_some_and(|s| !s.enabled);
        if !closed {
            let parent = ctx.parent_id().map(|id| id.to_string());
            // A write-capable tool must not run untracked: when the session
            // cannot be built the call fails visibly instead of executing
            // without file-checkpoint attribution.
            match wf_checkpoint::CheckpointSession::new_with_scope(
                manager.clone(),
                &ctx.execution_id.to_string(),
                parent.as_deref(),
                ctx.file_scope.inner.clone(),
            ) {
                Ok(session) => tool_ctx = tool_ctx.with_checkpoint_session(Some(session)),
                Err(e) => {
                    return failure_message(
                        call,
                        &tool_name,
                        ToolFailure::new(
                            ToolFailureCode::Internal,
                            format!("failed to build the file checkpoint session: {e}"),
                        )
                        .with_hint("Report this as an environment fault; retrying repeats it."),
                        workdir,
                    )
                }
            }
        }
    }
    let coordinator_lookup_root = scope_workdir
        .as_deref()
        .or_else(|| {
            effective_checkpoint
                .as_ref()
                .and_then(|manager| manager.workspace_root())
                .and_then(|root| root.to_str())
        });
    if let Some(root) = coordinator_lookup_root {
        if let Some(coordinator) = wf_checkpoint::WorkspaceCoordinator::lookup_for_path(root) {
            let execution_id = ctx.execution_id.to_string();
            let parent = ctx.parent_id().map(|id| id.to_string());
            coordinator.register_execution_fallback(&execution_id, parent.as_deref());
            let baseline = coordinator.observation_hashes(&execution_id);
            tool_ctx = tool_ctx
                .with_workspace_baseline(Some(baseline))
                .with_workspace_coordinator(Some(coordinator));
        }
    }

    // Tool-level approval gate (pre-execution side-effect guard, mirroring
    // the agent gate): the policy engine decides first; denials are final
    // and never reach the handler; approvals execute; only `Ask` consults
    // the external handler, failing closed when none is attached. With
    // neither options nor handler the call is auto-approved (library
    // opt-in default, same as the agent fast path).
    let (registered_tool, risk_level, tool_description) = ctx
        .tool_registry
        .as_ref()
        .and_then(|registry| registry.get_tool(&tool_name))
        .map(|tool| {
            let risk = tool
                .metadata
                .as_ref()
                .and_then(|m| m.risk_level)
                .map(|level| level.as_str().to_string());
            (Some(tool.clone()), risk, Some(tool.description.clone()))
        })
        .unwrap_or((None, None, None));
    let options = wf_types::tool::ToolExecutionOptions {
        // Honor the tool definition's own default so the workflow tool loop
        // and the agent loop resolve the same per-tool budget; absent means
        // the executor wrapper falls back to the shared constant.
        timeout: registered_tool
            .as_ref()
            .and_then(|tool| tool.default_timeout_ms),
        retries: None,
        retry_delay: None,
        exponential_backoff: None,
    };
    // A handler without explicit options falls back to ask-everything over
    // the default sensitive-file rules, like the agent gate, so attaching
    // a handler never silently weakens the baseline.
    let effective_options: Option<wf_types::tool::approval::ToolApprovalOptions> = match &ctx
        .tool_approval_options
    {
        Some(approval_options) => {
            let mut approval_options = approval_options.clone();
            if approval_options.file_permissions.is_none() {
                approval_options.file_permissions =
                    Some(wf_types::tool::file_permission::FilePermissionSettings::default_rules());
            }
            Some(approval_options)
        }
        None => {
            if ctx.tool_approval_handler.is_some() {
                Some(wf_types::tool::approval::ToolApprovalOptions::handler_fallback())
            } else {
                None
            }
        }
    };
    let approved = match effective_options {
        None => Ok(None),
        Some(approval_options) => {
            let request_data = wf_types::interaction::tool_approval::ToolApprovalRequestData {
                tool_call_id: call.id.clone(),
                tool_name: tool_name.clone(),
                tool_description: tool_description.clone(),
                parameters: args.clone(),
                risk_level: risk_level.clone(),
                resolved_domains: registered_tool
                    .as_ref()
                    .map(wf_tools::network_domains)
                    .filter(|domains| !domains.is_empty()),
                pending_queue: batch.map(|b| b.pending_queue.clone()),
                batch_id: batch.map(|b| b.batch_id.clone()),
                tool_index: batch.map(|b| b.index),
                total_tools: batch.map(|b| b.total),
                execution_id: Some(ctx.execution_id.to_string()),
                taint_sources: wf_tools::approval::taint_sources_for_execution(
                    &ctx.execution_id.to_string(),
                ),
            };
            let coordinator = wf_tools::approval::ToolApprovalCoordinator::new(approval_options);
            let mcp_manager = ctx
                .tool_registry
                .as_ref()
                .and_then(|registry| registry.mcp_manager());
            let mcp_registry = mcp_manager.as_ref().map(|m| m.registry().as_ref());
            let mcp_context = wf_tools::approval::McpToolContext {
                tool: registered_tool.as_ref(),
                mcp_registry,
            };
            let decision = coordinator
                .evaluate_with_mcp_context(
                    std::slice::from_ref(&request_data),
                    std::slice::from_ref(&mcp_context),
                )
                .remove(0);
            match decision {
                wf_tools::approval::ApprovalDecision::Approve => Ok(None),
                wf_tools::approval::ApprovalDecision::Deny(reason) => Err(reason),
                wf_tools::approval::ApprovalDecision::Ask => {
                    match &ctx.tool_approval_handler {
                        Some(handler) => {
                            let interaction_id =
                                format!("approval-{}-{}", wf_common::now(), call.id);
                            let request =
                                wf_execution_shared::approval::ToolApprovalRequest {
                                    tool_call_id: call.id.clone(),
                                    tool_name: tool_name.clone(),
                                    arguments: args.clone(),
                                    interaction_id,
                                    risk_level: risk_level.clone(),
                                    tool_description: tool_description.clone(),
                                    batch_id: batch.map(|b| b.batch_id.clone()),
                                    tool_index: batch.map(|b| b.index),
                                    total_tools: batch.map(|b| b.total),
                                    pending_queue: batch.map(|b| b.pending_queue.clone()),
                                };
                            // Approval waits never consume wall-clock budgets:
                            // mark the wait so the node timeout re-arms around
                            // it and the total budget check subtracts it.
                            crate::execution_budgets::begin_approval_wait(&ctx.variables);
                            let result = handler.request_approval(&request).await;
                            crate::execution_budgets::end_approval_wait(&ctx.variables);
                            match result.approved {
                                true => {
                                    if let Err(reason) = coordinator.recheck_edited_parameters(
                                        &request_data,
                                        mcp_context.tool,
                                        mcp_context.mcp_registry,
                                        result.edited_parameters.as_ref(),
                                    ) {
                                        Err(reason)
                                    } else {
                                        Ok(result.edited_parameters)
                                    }
                                }
                                false => Err(result.rejection_reason.unwrap_or_else(|| {
                                    "Rejected by user".to_string()
                                })),
                            }
                        }
                        None => Err(format!(
                            "No approval handler configured. Tool \"{tool_name}\" requires manual approval but no handler is registered."
                        )),
                    }
                }
            }
        }
    };

    let effective_args = match approved {
        Ok(edited) => edited.unwrap_or(args),
        Err(reason) => {
            return tool_result_message(
                &call.id,
                &tool_name,
                format!("Tool \"{tool_name}\" execution rejected: {reason}"),
                true,
            );
        }
    };

    let result = match &ctx.tool_registry {
        Some(registry) => match ctx.cancellation.clone() {
            Some(token) => {
                tokio::select! {
                    result = registry.execute_tool(&tool_name, &effective_args, &options, &tool_ctx) => result,
                    _ = token.cancelled() => Err(wf_tools::error::ToolError::Cancelled {
                        tool_id: tool_name.clone(),
                    }),
                }
            }
            None => {
                registry
                    .execute_tool(&tool_name, &effective_args, &options, &tool_ctx)
                    .await
            }
        },
        None => Err(wf_tools::error::ToolError::NotFound(tool_name.clone())),
    };

    let (message, ok) = match result {
        Ok(exec_result) if exec_result.success => {
            let message =
                wf_tools::tool_output::message_from_execution(&call.id, &tool_name, &exec_result);
            (message, true)
        }
        // A failed result carries its reason in `error`; dropping it left the
        // model with an empty tool message and no way to recover. Both the
        // payload failure and the typed failure render through the same
        // envelope as the agent loop.
        Ok(exec_result) => {
            let failure = ToolFailure::from_result(Some(&tool_name), &exec_result);
            (failure_message(call, &tool_name, failure, workdir), false)
        }
        Err(e) => {
            let failure = ToolFailure::from_tool_error(Some(&tool_name), &e);
            (failure_message(call, &tool_name, failure, workdir), false)
        }
    };
    // Result shaping may rewrite the text only; `ok` is an input to the
    // plugin, never an output (a failure cannot be laundered into a success).
    let (shaped_text, shaped_result) = apply_result(
        &ctx.middleware_chain,
        wf_execution_shared::middleware::MiddlewarePurpose::WorkflowNode,
        0,
        &tool_name,
        ok,
        &message_text(&message),
    )
    .await;
    if !shaped_result {
        return message;
    }
    // Shaping rewrites text only. A rich tool result keeps its blocks; turning
    // it into text here would drop the images and files the model needs.
    if matches!(
        &message.content,
        wf_types::message::MessageContentValue::Text(_)
    ) {
        let mut message = message;
        message.content = wf_types::message::MessageContentValue::Text(shaped_text);
        return message;
    }
    message
}

/// Plain-text view of a tool message, including placeholders for rich blocks.
fn message_text(message: &Message) -> String {
    wf_types::message::text_of_content(&message.content)
}

/// Render one failure into the single tool message shape used by this
/// engine: same envelope, same metadata bits as the agent loop.
fn failure_message(
    call: &wf_types::message::LlmToolCall,
    tool_name: &str,
    failure: ToolFailure,
    workdir: Option<&str>,
) -> Message {
    let rendered = failure.render(workdir);
    let mut metadata = None;
    rendered.apply_message_metadata(&mut metadata, &failure);
    let mut message = tool_result_message(&call.id, tool_name, rendered.text, true);
    message.metadata = metadata;
    message
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use wf_execution_shared::context::NodeExecutionContext;
    use wf_types::message::MessageContentValue;
    use wf_types::message::MessageRole;
    use wf_types::node::StaticNodeType;

    #[test]
    fn resolves_no_tools_without_config() {
        let vars = std::sync::Arc::new(dashmap::DashMap::new());
        let ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "llm1".to_string(),
            StaticNodeType::Llm,
            Value::Null,
            vars,
        )
        .with_node_config(serde_json::json!({}));
        assert!(resolve_tools(&ctx).unwrap().is_empty());
    }

    #[test]
    fn unknown_tool_errors() {
        let vars = std::sync::Arc::new(dashmap::DashMap::new());
        let registry = std::sync::Arc::new(wf_tools::registry::ToolRegistry::new());
        let ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "llm1".to_string(),
            StaticNodeType::Llm,
            Value::Null,
            vars,
        )
        .with_node_config(serde_json::json!({
            "tools": ["missing_tool"]
        }));
        let mut ctx = ctx;
        ctx.tool_registry = Some(registry);
        let err = resolve_tools(&ctx).unwrap_err();
        assert!(err.to_string().contains("missing_tool"));
    }

    #[tokio::test]
    async fn blocked_tool_is_intercepted_before_execution() {
        let vars = std::sync::Arc::new(dashmap::DashMap::new());
        vars.insert(
            format!("{}{}", wf_agent::BLOCKED_VARIABLE_PREFIX, "shell"),
            serde_json::json!(true),
        );
        let ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "llm1".to_string(),
            StaticNodeType::Llm,
            Value::Null,
            vars,
        );

        let call = wf_types::message::LlmToolCall {
            id: "call-1".to_string(),
            r#type: "function".to_string(),
            function: wf_types::message::LlmFunctionCall {
                name: "shell".to_string(),
                arguments: "{}".to_string(),
            },
            call_id: None,
            thought_signature: None,
        };
        let result = execute_tool_call(&ctx, &call, None, None).await;
        assert_eq!(result.role, MessageRole::Tool);
        assert_eq!(result.tool_call_id.as_deref(), Some("call-1"));
        let is_error = result
            .metadata
            .as_ref()
            .and_then(|m| m.get("is_error"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        assert!(is_error, "blocked call must surface as an error");
        assert!(
            matches!(&result.content, MessageContentValue::Text(t) if t.contains("not visible"))
        );
    }

    #[tokio::test]
    async fn unblocked_tool_executes_but_blocked_same_tool_is_rejected() {
        struct EchoBuiltin;
        #[async_trait]
        impl wf_tools::executor::BuiltinToolHandler for EchoBuiltin {
            fn tool_name(&self) -> &'static str {
                "echo_tool"
            }
            async fn handle(
                &self,
                parameters: &Value,
                _context: &wf_tools::executor::trait_def::ToolExecutionContext,
                _resources: &wf_tools::executor::BuiltinHandlerResources,
            ) -> wf_tools::error::ToolResult<Value> {
                Ok(parameters.clone())
            }
        }

        let vars = std::sync::Arc::new(dashmap::DashMap::new());
        let registry = std::sync::Arc::new(wf_tools::registry::ToolRegistry::new());
        registry.register_builtin_handler("echo_tool", std::sync::Arc::new(EchoBuiltin));
        let mut tool = wf_types::tool::Tool {
            id: wf_types::Id::from("echo_tool"),
            name: "echo_tool".to_string(),
            description: "echo".to_string(),
            tool_type: wf_types::tool::ToolType::BuiltIn,
            parameters: None,
            metadata: None,
            config: None,
            enabled: Some(true),
            strict: None,
            default_timeout_ms: None,
        };
        tool.parameters = Some(wf_types::tool::ToolParameterSchema {
            r#type: "object".into(),
            properties: Default::default(),
            required: Vec::new(),
            additional_properties: Some(true),
        });
        registry.register_tool(tool);

        let mut ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "llm1".to_string(),
            StaticNodeType::Llm,
            Value::Null,
            vars.clone(),
        );
        ctx.tool_registry = Some(registry);

        let call = wf_types::message::LlmToolCall {
            id: "call-1".to_string(),
            r#type: "function".to_string(),
            function: wf_types::message::LlmFunctionCall {
                name: "echo_tool".to_string(),
                arguments: "{\"x\": 1}".to_string(),
            },
            call_id: None,
            thought_signature: None,
        };

        let ok = execute_tool_call(&ctx, &call, None, None).await;
        let is_error = ok
            .metadata
            .as_ref()
            .and_then(|m| m.get("is_error"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        assert!(!is_error, "unblocked tool must execute");

        vars.insert(
            format!("{}{}", wf_agent::BLOCKED_VARIABLE_PREFIX, "echo_tool"),
            serde_json::json!(true),
        );
        let blocked = execute_tool_call(&ctx, &call, None, None).await;
        assert!(
            matches!(&blocked.content, MessageContentValue::Text(t) if t.contains("not visible"))
        );
    }

    #[tokio::test]
    async fn approval_wait_is_credited_to_execution_budget() {
        struct EchoBuiltin;
        #[async_trait]
        impl wf_tools::executor::BuiltinToolHandler for EchoBuiltin {
            fn tool_name(&self) -> &'static str {
                "echo_tool"
            }
            async fn handle(
                &self,
                parameters: &Value,
                _context: &wf_tools::executor::trait_def::ToolExecutionContext,
                _resources: &wf_tools::executor::BuiltinHandlerResources,
            ) -> wf_tools::error::ToolResult<Value> {
                Ok(parameters.clone())
            }
        }

        struct SleepyApprover;
        #[async_trait]
        impl wf_execution_shared::approval::ToolApprovalHandler for SleepyApprover {
            async fn request_approval(
                &self,
                request: &wf_execution_shared::approval::ToolApprovalRequest,
            ) -> wf_execution_shared::approval::ToolApprovalResult {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                wf_execution_shared::approval::ToolApprovalResult::approved(
                    request.tool_call_id.clone(),
                )
            }
        }

        let vars = std::sync::Arc::new(dashmap::DashMap::new());
        let registry = std::sync::Arc::new(wf_tools::registry::ToolRegistry::new());
        registry.register_builtin_handler("echo_tool", std::sync::Arc::new(EchoBuiltin));
        let mut tool = wf_types::tool::Tool {
            id: wf_types::Id::from("echo_tool"),
            name: "echo_tool".to_string(),
            description: "echo".to_string(),
            tool_type: wf_types::tool::ToolType::BuiltIn,
            parameters: None,
            metadata: None,
            config: None,
            enabled: Some(true),
            strict: None,
            default_timeout_ms: None,
        };
        tool.parameters = Some(wf_types::tool::ToolParameterSchema {
            r#type: "object".into(),
            properties: Default::default(),
            required: Vec::new(),
            additional_properties: Some(true),
        });
        registry.register_tool(tool);

        let mut ctx = NodeExecutionContext::new(
            wf_types::Id::new(),
            "llm1".to_string(),
            StaticNodeType::Llm,
            Value::Null,
            vars.clone(),
        );
        ctx.tool_registry = Some(registry);
        ctx.tool_approval_options =
            Some(wf_types::tool::approval::ToolApprovalOptions::handler_fallback());
        ctx.tool_approval_handler = Some(std::sync::Arc::new(SleepyApprover));

        let call = wf_types::message::LlmToolCall {
            id: "call-1".to_string(),
            r#type: "function".to_string(),
            function: wf_types::message::LlmFunctionCall {
                name: "echo_tool".to_string(),
                arguments: "{\"x\": 1}".to_string(),
            },
            call_id: None,
            thought_signature: None,
        };

        let ok = execute_tool_call(&ctx, &call, None, None).await;
        let is_error = ok
            .metadata
            .as_ref()
            .and_then(|m| m.get("is_error"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        assert!(!is_error, "approved tool must execute");
        let waited = crate::execution_budgets::approval_wait_ms(&vars);
        assert!(
            waited >= 50,
            "approval wait must be credited, got {waited}ms"
        );
        assert_eq!(
            crate::execution_budgets::approval_wait_started_ms(&vars),
            None,
            "in-progress marker must land after the wait"
        );
    }
}
