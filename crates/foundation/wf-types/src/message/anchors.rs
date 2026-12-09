//! Fold segments: caller-written and engine-written summaries sharing
//! one ordered table.
//!
//! Automatic compaction only sees token pressure (thresholds and block
//! states); it cannot know which segment carries the contradiction the user
//! cares about. An anchor says "everything up to this position is settled,
//! read the summary instead". The projection layers keep the history
//! append-only and replace the covered prefix with the anchor summaries, so
//! folding never deletes what the user may want to re-read or re-anchor.
//!
//! One model serves all three session kinds; only the position differs:
//! linear chat addresses messages by id, agent loops and workflow arrays by
//! stable sequence coordinates, conversation trees by node id.

use serde::{Deserialize, Serialize};

/// Where one anchor cuts the history.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(tag = "kind")]
pub enum AnchorPosition {
    /// Linear chat: cover `(start_message_id, end_message_id]`. Absent
    /// `start_message_id` covers from the first message.
    #[serde(rename = "messageRange")]
    MessageRange {
        start_message_id: Option<String>,
        end_message_id: String,
    },
    /// Agent loops and workflow arrays: cover `[start_seq, end_seq]` in
    /// stable sequence coordinates.
    #[serde(rename = "seqRange")]
    SeqRange { start_seq: u64, end_seq: u64 },
    /// Conversation tree: cover the path prefix `root..=node_id`.
    #[serde(rename = "treeNode")]
    TreeNode { node_id: String },
}

/// Where one fold segment came from. Manual segments carry caller-written
/// text; auto segments carry engine summaries produced by the compaction
/// chain. Both share one ordered table so the read projection has a single
/// source of truth.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum AnchorOrigin {
    /// Caller-written summary.
    #[default]
    Manual,
    /// Engine-written compaction summary.
    Auto,
}

/// One folding anchor.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub struct Anchor {
    pub id: String,
    /// Summary of the covered segment. Manual summaries are caller-written;
    /// auto summaries are engine-written compaction results.
    pub summary: String,
    pub position: AnchorPosition,
    /// Who defined the anchor (user id or surface name).
    #[serde(default)]
    pub author: String,
    pub created_at: i64,
    /// Segment origin. Defaults to manual for records written before the
    /// unified fold table.
    #[serde(default)]
    pub origin: AnchorOrigin,
}

/// Anchor with its range resolved back to the message ids surfaces
/// display. Sequence coordinates never leave the backend: creation accepts
/// message ids and listing resolves them back, so UI layers address history
/// purely by message id.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub struct AnchorView {
    pub anchor: Anchor,
    /// First covered message. Absent means the anchor starts at the first
    /// history message and the id could not be resolved (empty history).
    pub start_message_id: Option<String>,
    /// Last covered message. Absent when the id left the history.
    pub end_message_id: Option<String>,
}

/// One named message array of a workflow execution: identity plus the
/// counts an array browser needs before loading bodies.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub struct ArraySummary {
    pub context_id: String,
    pub message_count: usize,
    pub anchor_count: usize,
}

impl Anchor {
    /// Covered sequence interval. `None` for non-sequence positions.
    pub fn seq_range(&self) -> Option<(u64, u64)> {
        match &self.position {
            AnchorPosition::SeqRange { start_seq, end_seq } => Some((*start_seq, *end_seq)),
            _ => None,
        }
    }

    /// Whether this segment was written by automatic compaction.
    pub fn is_auto(&self) -> bool {
        matches!(self.origin, AnchorOrigin::Auto)
    }
}
