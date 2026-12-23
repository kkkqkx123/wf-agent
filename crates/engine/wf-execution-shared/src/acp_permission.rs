//! ACP permission decider built from an execution's approval wiring.
//!
//! Mirrors the local tool gate exactly: the policy coordinator decides
//! first (denials are final), only `Ask` reaches the human handler, and
//! an `Ask` without a handler fails closed instead of waiting forever.

use std::sync::Arc;
use tokio_util::sync::CancellationToken;

use wf_acp::host::{AcpPermissionDecider, AcpPermissionDecision, AcpPermissionRequest};
use wf_types::tool::approval::ToolApprovalOptions;

use crate::approval::{ToolApprovalHandler, ToolApprovalRequest};

/// Decider over one execution's approval options and human handler.
pub struct ExecutionAcpPermissionDecider {
    options: ToolApprovalOptions,
    handler: Option<Arc<dyn ToolApprovalHandler>>,
}

/// Build the decider for an execution context. `None` (no options and no
/// handler) keeps the host adapter's policy-only fallback, matching the
/// local gate where an unwired execution auto-approves local tools but
/// external permission asks still fail closed.
pub fn acp_permission_decider(
    options: Option<ToolApprovalOptions>,
    handler: Option<Arc<dyn ToolApprovalHandler>>,
) -> Option<Arc<dyn AcpPermissionDecider>> {
    match (options, handler) {
        (None, None) => None,
        (Some(options), handler) => {
            Some(Arc::new(ExecutionAcpPermissionDecider { options, handler }))
        }
        (None, Some(handler)) => Some(Arc::new(ExecutionAcpPermissionDecider {
            options: ToolApprovalOptions::handler_fallback(),
            handler: Some(handler),
        })),
    }
}

#[async_trait::async_trait]
impl AcpPermissionDecider for ExecutionAcpPermissionDecider {
    async fn decide(
        &self,
        request: &AcpPermissionRequest,
        cancel: CancellationToken,
    ) -> AcpPermissionDecision {
        let data = wf_tools::acp::host::synthetic_approval_request(request);
        let coordinator = wf_tools::approval::ToolApprovalCoordinator::new(self.options.clone());
        let decision = coordinator.evaluate(std::slice::from_ref(&data))[0].clone();
        match decision {
            wf_tools::approval::ApprovalDecision::Approve => request.pick_allow_once(),
            wf_tools::approval::ApprovalDecision::Deny(_) => request.pick_reject_once(),
            wf_tools::approval::ApprovalDecision::Ask => {
                let Some(handler) = &self.handler else {
                    return AcpPermissionDecision::Cancelled;
                };
                let approval_request = ToolApprovalRequest {
                    tool_call_id: request.tool_call_id.clone(),
                    tool_name: data.tool_name.clone(),
                    arguments: data.parameters.clone(),
                    interaction_id: format!("acp-{}-{}", wf_common::now(), request.tool_call_id),
                    risk_level: data.risk_level.clone(),
                    tool_description: Some(request.title.clone()),
                    batch_id: None,
                    tool_index: None,
                    total_tools: None,
                    pending_queue: None,
                };
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => AcpPermissionDecision::Cancelled,
                    result = handler.request_approval(&approval_request) => {
                        if result.edited_parameters.is_some() {
                            // ACP permission outcomes carry no edited
                            // parameters; the edit is dropped explicitly
                            // rather than silently applied.
                            tracing::debug!(
                                tool_call_id = %request.tool_call_id,
                                "ACP permission approval carried edited parameters; ACP cannot express edits, dropping them"
                            );
                        }
                        if result.approved {
                            request.pick_allow_once()
                        } else {
                            request.pick_reject_once()
                        }
                    }
                }
            }
        }
    }
}
