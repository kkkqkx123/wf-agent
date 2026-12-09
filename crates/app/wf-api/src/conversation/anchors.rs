//! Manual folding anchors for conversation trees.
//!
//! An anchor marks a node whose path prefix the model reads as the
//! caller-written summary instead of the raw prefix messages. Anchors live
//! on the tree document, so fork inherits them with no remap: node ids are
//! stable across fork, only message ids are re-keyed. The driver applies
//! anchors to the parent path only; the current node's own messages always
//! enter raw.

use wf_types::message::anchors::{Anchor, AnchorPosition};

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

/// Anchors of one tree session, oldest first.
pub async fn list_tree_anchors(ctx: &ApiContext, session_id: &str) -> ApiResult<Vec<Anchor>> {
    crate::conversation::require_chat_session(ctx, session_id).await?;
    let tree = super::store::load_existing(ctx, session_id)
        .await?
        .ok_or_else(|| ApiError::not_found("conversation tree", session_id))?;
    let mut anchors = tree.anchors.clone();
    anchors.sort_by_key(|anchor| anchor.created_at);
    Ok(anchors)
}

/// Anchor the path prefix ending at `node_id` to a caller-written
/// summary. The node must exist and must not already carry an anchor;
/// the summary must be non-empty. The system never invents segment text.
pub async fn create_tree_anchor(
    ctx: &ApiContext,
    session_id: &str,
    node_id: String,
    summary: String,
    author: String,
) -> ApiResult<Anchor> {
    crate::conversation::require_chat_session(ctx, session_id).await?;
    let mut tree = super::store::load_existing(ctx, session_id)
        .await?
        .ok_or_else(|| ApiError::not_found("conversation tree", session_id))?;
    if tree.node(&node_id).is_none() {
        return Err(ApiError::not_found(
            "conversation node",
            &format!("{session_id}:{node_id}"),
        ));
    }
    let summary = summary.trim().to_string();
    if summary.is_empty() {
        return Err(ApiError::Validation(
            "anchor summary must not be empty".to_string(),
        ));
    }
    if tree.anchors.iter().any(|anchor| {
        matches!(&anchor.position, AnchorPosition::TreeNode { node_id: kept } if kept == &node_id)
    }) {
        return Err(ApiError::Conflict(format!(
            "node '{node_id}' already carries an anchor"
        )));
    }
    let author = author.trim().to_string();
    let anchor = Anchor {
        id: wf_common::generate_id(),
        position: AnchorPosition::TreeNode {
            node_id: node_id.clone(),
        },
        summary,
        author: if author.is_empty() {
            "user".to_string()
        } else {
            author
        },
        created_at: wf_common::now(),
        origin: wf_types::message::anchors::AnchorOrigin::Manual,
    };
    tree.anchors.push(anchor.clone());
    tree.updated_at = wf_common::now();
    tree.version = tree.version.saturating_add(1);
    super::store::save_tree(ctx, &tree).await?;
    Ok(anchor)
}

/// Drop one anchor. Nodes and messages are untouched; the next request
/// projects the raw prefix again. Returns whether an anchor was removed.
pub async fn delete_tree_anchor(
    ctx: &ApiContext,
    session_id: &str,
    anchor_id: &str,
) -> ApiResult<bool> {
    crate::conversation::require_chat_session(ctx, session_id).await?;
    let mut tree = super::store::load_existing(ctx, session_id)
        .await?
        .ok_or_else(|| ApiError::not_found("conversation tree", session_id))?;
    let before = tree.anchors.len();
    tree.anchors.retain(|anchor| anchor.id != anchor_id);
    if tree.anchors.len() == before {
        return Ok(false);
    }
    tree.updated_at = wf_common::now();
    tree.version = tree.version.saturating_add(1);
    super::store::save_tree(ctx, &tree).await?;
    Ok(true)
}

/// Project the anchored view over a root-first path: one caller-written
/// summary per anchored prefix in depth order, then the raw tail. The
/// path carries `(node_id, message)` pairs in projection order; anchors
/// that name nodes off this path are skipped so a stale anchor can hide
/// nothing.
pub fn apply_tree_anchors(
    path: Vec<(String, wf_types::message::Message)>,
    anchors: &[Anchor],
) -> Vec<wf_types::message::Message> {
    if path.is_empty() || anchors.is_empty() {
        return path.into_iter().map(|(_, message)| message).collect();
    }
    // Depth rank of each node on this path from its position in the
    // projection order; the last message of a node ends its segment.
    let mut rank_of: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (index, (node_id, _)) in path.iter().enumerate() {
        rank_of.insert(node_id.as_str(), index);
    }
    let mut cuts: Vec<(usize, &str)> = Vec::new();
    for anchor in anchors {
        if let AnchorPosition::TreeNode { node_id } = &anchor.position {
            if let Some(&rank) = rank_of.get(node_id.as_str()) {
                cuts.push((rank, anchor.summary.as_str()));
            }
        }
    }
    if cuts.is_empty() {
        return path.into_iter().map(|(_, message)| message).collect();
    }
    cuts.sort();
    cuts.dedup_by(|a, b| a.0 == b.0);
    let mut projected = Vec::new();
    let mut cursor = 0;
    for (rank, summary) in cuts {
        if rank < cursor {
            continue;
        }
        projected.push(wf_types::message::Message::system_text(summary.to_string()));
        cursor = rank.saturating_add(1);
    }
    projected.extend(path.into_iter().skip(cursor).map(|(_, message)| message));
    projected
}

#[cfg(test)]
mod tests {
    use wf_types::message::anchors::{Anchor, AnchorPosition};
    use wf_types::message::{Message, MessageContentValue, MessageRole};

    fn message(id: &str, body: &str) -> Message {
        Message {
            id: id.to_string(),
            role: MessageRole::User,
            content: MessageContentValue::Text(body.to_string()),
            timestamp: 1,
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }
    }

    fn anchor(id: &str, node_id: &str, summary: &str) -> Anchor {
        Anchor {
            id: id.to_string(),
            position: AnchorPosition::TreeNode {
                node_id: node_id.to_string(),
            },
            summary: summary.to_string(),
            author: "tester".to_string(),
            created_at: 1,
            origin: wf_types::message::anchors::AnchorOrigin::Manual,
        }
    }

    fn text_of(message: &Message) -> String {
        match &message.content {
            MessageContentValue::Text(text) => text.clone(),
            _ => String::new(),
        }
    }

    #[test]
    fn anchored_prefixes_fold_in_depth_order() {
        let path = vec![
            ("n1".to_string(), message("m1", "q1")),
            ("n2".to_string(), message("m2", "a1")),
            ("n3".to_string(), message("m3", "q2")),
            ("n4".to_string(), message("m4", "a2")),
        ];
        let anchors = vec![
            anchor("a1", "n2", "first settled"),
            anchor("a2", "n4", "second settled"),
        ];
        let projected = super::apply_tree_anchors(path, &anchors);
        assert_eq!(projected.len(), 2);
        assert_eq!(text_of(&projected[0]), "first settled");
        assert_eq!(text_of(&projected[1]), "second settled");
    }

    #[test]
    fn off_path_anchors_are_skipped_and_tail_stays_raw() {
        let path = vec![
            ("n1".to_string(), message("m1", "q1")),
            ("n2".to_string(), message("m2", "a1")),
        ];
        let anchors = vec![anchor("a1", "elsewhere", "stale")];
        let projected = super::apply_tree_anchors(path, &anchors);
        assert_eq!(projected.len(), 2);
        assert_eq!(text_of(&projected[0]), "q1");
    }

    #[test]
    fn anchor_covers_the_prefix_through_its_node() {
        let path = vec![
            ("n1".to_string(), message("m1", "q1")),
            ("n2".to_string(), message("m2", "a1")),
            ("n3".to_string(), message("m3", "q2")),
        ];
        let anchors = vec![anchor("a1", "n1", "start settled")];
        let projected = super::apply_tree_anchors(path, &anchors);
        assert_eq!(projected.len(), 3);
        assert_eq!(text_of(&projected[0]), "start settled");
        assert_eq!(text_of(&projected[1]), "a1");
        assert_eq!(text_of(&projected[2]), "q2");
    }
}
