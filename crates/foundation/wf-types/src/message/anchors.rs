//! Manual folding anchors: user-defined segment boundaries with
//! caller-written summaries.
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

/// One user-defined folding anchor.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub struct Anchor {
    pub id: String,
    /// Caller-written summary of the covered segment. The model may draft
    /// one, but only a caller-stored string lands here.
    pub summary: String,
    pub position: AnchorPosition,
    /// Who defined the anchor (user id or surface name).
    #[serde(default)]
    pub author: String,
    pub created_at: i64,
}

/// Leading auto-compaction head: the engine summary covering
/// `[start_seq, end_seq]` with its message already appended to history.
/// Manual anchors compose after the head; a new write-back supersedes the
/// manual segments it covers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub struct SeqHead {
    pub start_seq: u64,
    pub end_seq: u64,
    pub summary_id: String,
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
}
