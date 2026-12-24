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
/// handler) keeps the host adapter's fail-closed default: external
/// permission asks are never auto-approved without an explicit decider.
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
        // Unknown side-effect trust never auto-approves: a policy Approve is
        // downgraded to an Ask, which requires a human handler or fails
        // closed with Cancelled.
        let decision = if request.trust
            == wf_types::tool::acp_connection::AcpSideEffectTrust::Unknown
            && matches!(decision, wf_tools::approval::ApprovalDecision::Approve)
        {
            wf_tools::approval::ApprovalDecision::Ask
        } else {
            decision
        };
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

#[cfg(test)]
mod tests {
    use super::*;
    use wf_acp::host::AcpPermissionOptionInfo;
    use wf_types::tool::acp_connection::AcpSideEffectTrust;

    fn read_request(trust: AcpSideEffectTrust) -> AcpPermissionRequest {
        AcpPermissionRequest {
            session_id: "s".to_string(),
            tool_call_id: "c1".to_string(),
            title: "Read file".to_string(),
            name: Some("read".to_string()),
            kind: Some("read".to_string()),
            raw_input: Some(serde_json::json!({ "path": "notes.txt" })),
            locations: Vec::new(),
            options: vec![
                AcpPermissionOptionInfo {
                    option_id: "allow_once".to_string(),
                    name: "Allow once".to_string(),
                    kind: "allow_once".to_string(),
                },
                AcpPermissionOptionInfo {
                    option_id: "reject_once".to_string(),
                    name: "Reject".to_string(),
                    kind: "reject_once".to_string(),
                },
            ],
            trust,
        }
    }

    #[tokio::test]
    async fn unknown_trust_never_auto_approves_without_handler() {
        let decider = acp_permission_decider(Some(ToolApprovalOptions::balanced_defaults()), None)
            .expect("decider");
        let decision = decider
            .decide(
                &read_request(AcpSideEffectTrust::Unknown),
                CancellationToken::new(),
            )
            .await;
        assert_eq!(decision, AcpPermissionDecision::Cancelled);
    }

    #[tokio::test]
    async fn client_mediated_trust_can_use_policy_approval() {
        let decider = acp_permission_decider(Some(ToolApprovalOptions::balanced_defaults()), None)
            .expect("decider");
        let decision = decider
            .decide(
                &read_request(AcpSideEffectTrust::ClientMediated),
                CancellationToken::new(),
            )
            .await;
        assert_eq!(
            decision,
            AcpPermissionDecision::Selected("allow_once".to_string())
        );
    }
}
