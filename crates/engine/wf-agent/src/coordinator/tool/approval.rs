use serde_json::Value;
use std::sync::Arc;

use wf_tools::approval::{
    browser_grant_hit_for, browser_grant_target, computer_grant_hit_for, computer_grant_target,
    invalidate_browser_grant_for, invalidate_computer_grant_for, record_browser_grant_for,
    record_computer_grant_for, ApprovalDecision, McpToolContext, ToolApprovalCoordinator,
};
use wf_types::interaction::tool_approval::{PendingToolCallInfo, ToolApprovalRequestData};
use wf_types::message::LlmToolCall;
use wf_types::tool::approval::ToolApprovalOptions;

use crate::approval::{ToolApprovalHandler, ToolApprovalRequest};
use crate::entity::AgentLoopEntity;

use super::runner::{risk_level_enum_of, risk_level_of, tool_description_of};
use super::types::ApprovalOutcome;

/// Approval engine adapter for a batch of tool calls.
///
/// Wraps the policy evaluation (`ToolApprovalCoordinator`) plus the optional
/// human handler: policy denials are final and never escalate; pending calls
/// are routed through the registered handler with the batch context.
pub(crate) struct ToolApprovalGate {
    options: Option<ToolApprovalOptions>,
    handler: Option<Arc<dyn ToolApprovalHandler>>,
}

impl ToolApprovalGate {
    pub(crate) fn new(
        options: Option<ToolApprovalOptions>,
        handler: Option<Arc<dyn ToolApprovalHandler>>,
    ) -> Self {
        Self { options, handler }
    }

    /// Current approval wiring (options + handler); lets callers rebuild
    /// the coordinator without silently dropping the approval contract.
    pub(crate) fn config(
        &self,
    ) -> (
        Option<ToolApprovalOptions>,
        Option<Arc<dyn ToolApprovalHandler>>,
    ) {
        (self.options.clone(), self.handler.clone())
    }

    /// Run the approval engine for a batch of tool calls. Produces one
    /// outcome per tool call, in order.
    pub(crate) async fn approve_tool_calls(
        &self,
        entity: &AgentLoopEntity,
        tool_calls: &[LlmToolCall],
        registry: &wf_tools::registry::ToolRegistry,
    ) -> Vec<ApprovalOutcome> {
        // Fast path: no handler and no options -> auto-approve everything.
        if self.handler.is_none() && self.options.is_none() {
            return tool_calls
                .iter()
                .map(|_| ApprovalOutcome::Execute {
                    edited_parameters: None,
                })
                .collect();
        }

        let execution_id = entity.id().to_string();
        let taint_sources = wf_tools::approval::taint_sources_for_execution(&execution_id);
        let requests: Vec<ToolApprovalRequestData> = tool_calls
            .iter()
            .map(|tc| ToolApprovalRequestData {
                tool_call_id: tc.id.clone(),
                tool_name: tc.function.name.clone(),
                tool_description: tool_description_of(registry, &tc.function.name),
                parameters: serde_json::from_str(&tc.function.arguments).unwrap_or(Value::Null),
                risk_level: risk_level_of(registry, &tc.function.name),
                resolved_domains: registry
                    .get_tool(&tc.function.name)
                    .map(|tool| wf_tools::network_domains(&tool))
                    .filter(|domains| !domains.is_empty()),
                pending_queue: None,
                batch_id: None,
                tool_index: None,
                total_tools: None,
                execution_id: Some(execution_id.clone()),
                taint_sources: taint_sources.clone(),
            })
            .collect();

        // When a handler is registered it controls the policy; without
        // explicit options fall back to ask-everything for the handler.
        let options = self
            .options
            .clone()
            .unwrap_or_else(ToolApprovalOptions::handler_fallback);

        let coordinator = ToolApprovalCoordinator::new(options);
        let mcp_manager = registry.mcp_manager();
        let mcp_registry = mcp_manager.as_ref().map(|m| m.registry().as_ref());
        let snapshot: Vec<Option<wf_types::tool::Tool>> = tool_calls
            .iter()
            .map(|tc| {
                registry
                    .list_tools()
                    .into_iter()
                    .find(|t| t.name == tc.function.name)
            })
            .collect();
        let contexts: Vec<McpToolContext<'_>> = snapshot
            .iter()
            .map(|tool| McpToolContext {
                tool: tool.as_ref(),
                mcp_registry,
            })
            .collect();
        let decisions = coordinator.evaluate_with_mcp_context(&requests, &contexts);
        let batch = ToolApprovalCoordinator::batch_from_decisions(requests.clone(), &decisions);

        // Policy denials are final: they must never be escalated into a
        // human approval request, so drop them from the pending set before
        // the interaction loop runs.
        let asks: Vec<usize> = batch
            .pending
            .iter()
            .copied()
            .filter(|idx| !matches!(decisions[*idx], ApprovalDecision::Deny(_)))
            .collect();
        // Wider desktop and browser scopes skip the prompt on a grant hit, but never
        // skip the policy denial above: a terminal refusal stays terminal.
        // Unresolvable targets simply miss and ask every time.
        let mut granted: Vec<usize> = Vec::new();
        let mut need_ask: Vec<usize> = Vec::new();
        for idx in asks {
            let hit = computer_grant_hit_for(
                &execution_id,
                contexts[idx].tool,
                &requests[idx].parameters,
            ) || browser_grant_hit_for(&execution_id, contexts[idx].tool);
            if hit {
                granted.push(idx);
            } else {
                need_ask.push(idx);
            }
        }

        let mut outcomes: Vec<ApprovalOutcome> = decisions
            .iter()
            .enumerate()
            .map(|(idx, decision)| match decision {
                ApprovalDecision::Deny(reason) => ApprovalOutcome::Rejected {
                    reason: reason.clone(),
                },
                _ => ApprovalOutcome::Rejected {
                    reason: format!("internal: unclassified (tool call {idx})"),
                },
            })
            .collect();

        for idx in &batch.auto_approved {
            outcomes[*idx] = ApprovalOutcome::Execute {
                edited_parameters: None,
            };
        }
        for idx in &granted {
            outcomes[*idx] = ApprovalOutcome::Execute {
                edited_parameters: None,
            };
        }

        for idx in &need_ask {
            let tc = &tool_calls[*idx];
            let outcome = match self.handler.as_ref() {
                Some(handler) => {
                    let interaction_id = format!("approval-{}-{}", wf_common::now(), tc.id);
                    let request = ToolApprovalRequest {
                        tool_call_id: tc.id.clone(),
                        tool_name: tc.function.name.clone(),
                        arguments: serde_json::from_str(&tc.function.arguments)
                            .unwrap_or(Value::Null),
                        interaction_id,
                        risk_level: risk_level_of(registry, &tc.function.name),
                        tool_description: tool_description_of(registry, &tc.function.name),
                        batch_id: Some(batch.batch_id.clone()),
                        tool_index: Some(*idx as u32),
                        total_tools: Some(tool_calls.len() as u32),
                        pending_queue: Some(
                            need_ask
                                .iter()
                                .map(|p| PendingToolCallInfo {
                                    id: tool_calls[*p].id.clone(),
                                    name: tool_calls[*p].function.name.clone(),
                                    arguments: Some(
                                        serde_json::from_str(&tool_calls[*p].function.arguments)
                                            .unwrap_or(Value::Null),
                                    ),
                                    risk_level: risk_level_enum_of(
                                        registry,
                                        &tool_calls[*p].function.name,
                                    ),
                                })
                                .collect(),
                        ),
                    };

                    // Approval waits must not consume the wall-clock budget.
                    let _guard = entity.timeout_manager().pause_handle();
                    let result = handler.request_approval(&request).await;
                    if result.approved {
                        match coordinator.recheck_edited_parameters(
                            &requests[*idx],
                            contexts[*idx].tool,
                            contexts[*idx].mcp_registry,
                            result.edited_parameters.as_ref(),
                        ) {
                            Ok(()) => {
                                if let Some(target) = computer_grant_target(
                                    contexts[*idx].tool,
                                    &requests[*idx].parameters,
                                ) {
                                    record_computer_grant_for(&execution_id, &target);
                                }
                                if let Some(target) =
                                    browser_grant_target(contexts[*idx].tool)
                                {
                                    record_browser_grant_for(&execution_id, &target);
                                }
                                ApprovalOutcome::Execute {
                                    edited_parameters: result.edited_parameters,
                                }
                            }
                            Err(reason) => {
                                if let Some(target) = computer_grant_target(
                                    contexts[*idx].tool,
                                    &requests[*idx].parameters,
                                ) {
                                    invalidate_computer_grant_for(&execution_id, &target);
                                }
                                if let Some(target) =
                                    browser_grant_target(contexts[*idx].tool)
                                {
                                    invalidate_browser_grant_for(&execution_id, &target);
                                }
                                ApprovalOutcome::Rejected { reason }
                            }
                        }
                    } else {
                        ApprovalOutcome::Rejected {
                            reason: result
                                .rejection_reason
                                .unwrap_or_else(|| "Rejected by user".to_string()),
                        }
                    }
                }
                None => ApprovalOutcome::Rejected {
                    reason: format!(
                        "No approval handler configured. Tool \"{}\" requires manual approval but no handler is registered.",
                        tc.function.name
                    ),
                },
            };
            outcomes[*idx] = outcome;
        }

        outcomes
    }
}
