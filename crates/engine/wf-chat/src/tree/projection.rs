//! Path projection: turning a tree path into the message list a model sees.
//!
//! Only the path matters, which is why "attach a branch" is a head switch
//! (`active_leaf`) or a surgery, and why branches that are not on the path can
//! never leak into the context.

use wf_types::{ConversationTree, MessageRef, NodeId};

/// What a projected message is doing in the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectedRole {
    /// Injected ahead of the user message (mention receipts and the like).
    Context,
    User,
    /// Assistant tool call or tool result inside the reply's trace.
    ToolTrace,
    Reply,
}

/// One message of a projected path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedRef {
    pub node_id: NodeId,
    pub message: MessageRef,
    pub role: ProjectedRole,
    /// Whether the message actually enters the context. `false` marks a reply
    /// the caller may still show but must not send.
    pub retained: bool,
}

/// Estimate the token cost of already materialized path messages. The tree
/// stays structure-only; callers load bodies and reuse this shared counter
/// so path budgets agree with every other emitter instead of growing a
/// tree-local estimator. Structure-only chunk compression stays out of scope.
pub fn estimate_projected_messages(messages: &[wf_types::message::Message]) -> u64 {
    wf_execution_shared::context_store::stable_projection(messages)
}

/// Narrow materialized path messages to the largest fitting suffix for a
/// per-request budget. History (tree nodes and the message store) stays
/// intact; only the request narrows. A zero limit disables the bound and
/// an already fitting path passes through unchanged. The newest message
/// is always kept so the current turn can still run.
pub fn truncate_to_budget(
    messages: Vec<wf_types::message::Message>,
    limit: u64,
) -> (Vec<wf_types::message::Message>, usize) {
    if limit == 0 || messages.is_empty() {
        return (messages, 0);
    }
    if estimate_projected_messages(&messages) <= limit {
        return (messages, 0);
    }
    let mut used = 0u64;
    let mut kept = 0usize;
    for message in messages.iter().rev() {
        used = used.saturating_add(wf_llm::count::estimate_message_tokens(message) as u64);
        if used > limit {
            break;
        }
        kept += 1;
    }
    let kept = kept.max(1).min(messages.len());
    let dropped = messages.len().saturating_sub(kept);
    if dropped == 0 {
        return (messages, 0);
    }
    (messages[messages.len() - kept..].to_vec(), dropped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::message::{Message, MessageContentValue, MessageRole};

    fn text(id: &str, body: &str) -> Message {
        Message {
            id: id.to_string(),
            role: MessageRole::User,
            content: MessageContentValue::Text(body.to_string()),
            timestamp: 0,
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }
    }

    #[test]
    fn fitting_path_passes_through() {
        let messages = vec![text("a", "hi")];
        let (kept, dropped) = truncate_to_budget(messages, 0);
        assert_eq!(dropped, 0);
        assert_eq!(kept.len(), 1);
    }

    #[test]
    fn over_budget_path_keeps_fitting_suffix_and_reports_dropped() {
        let messages = vec![
            text("a", "first message here"),
            text("b", "second message here"),
            text("c", "third message here"),
        ];
        let full = estimate_projected_messages(&messages);
        assert!(full > 1);
        let (kept, dropped) = truncate_to_budget(messages, 1);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "c");
        assert_eq!(dropped, 2);
    }

    #[test]
    fn single_huge_message_still_runs() {
        let messages = vec![text("only", "a very long message body here")];
        let (kept, dropped) = truncate_to_budget(messages, 1);
        assert_eq!(kept.len(), 1);
        assert_eq!(dropped, 0);
    }
}

/// Project the path ending at `leaf`.
///
/// A soft-deleted node contributes nothing itself, but its descendants are
/// projected normally: deleting a middle node must not orphan the branch that
/// hangs below it.
pub fn project(tree: &ConversationTree, leaf: &str) -> Vec<ProjectedRef> {
    let Some(path) = tree.path_to(leaf) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(path.len() * 2);
    for node in path {
        if node.is_deleted() {
            continue;
        }
        for context in &node.context {
            out.push(ProjectedRef {
                node_id: node.id.clone(),
                message: context.clone(),
                role: ProjectedRole::Context,
                retained: true,
            });
        }
        out.push(ProjectedRef {
            node_id: node.id.clone(),
            message: node.user.clone(),
            role: ProjectedRole::User,
            retained: true,
        });
        if node.kind == wf_types::NodeKind::Premise {
            continue;
        }
        let Some(reply) = node.reply.as_ref() else {
            continue;
        };
        if !reply.state.in_context() {
            continue;
        }
        for trace in &reply.trace {
            out.push(ProjectedRef {
                node_id: node.id.clone(),
                message: trace.clone(),
                role: ProjectedRole::ToolTrace,
                retained: true,
            });
        }
        out.push(ProjectedRef {
            node_id: node.id.clone(),
            message: reply.message.clone(),
            role: ProjectedRole::Reply,
            retained: true,
        });
    }
    out
}
