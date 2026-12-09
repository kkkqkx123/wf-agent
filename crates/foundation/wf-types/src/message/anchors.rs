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

/// How one live fold segment relates to an incoming engine interval.
/// Both intervals are closed and already ordered; non-sequence anchors
/// never reach classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoldOverlap {
    /// No shared sequence: the segment stays untouched.
    Disjoint,
    /// The segment sits fully inside the incoming interval: prune it.
    Contained,
    /// Partial overlap: the incoming interval absorbs the segment.
    Straddling,
    /// The segment fully covers the incoming interval: reject the write.
    Covering,
}

/// Classify one anchor interval against an incoming replacement interval.
/// Callers guarantee `start_seq <= end_seq`; anchor inversion never
/// classifies as contained, so corrupt table entries fail closed.
///
/// Boundary sharing counts as overlap: an anchor ending exactly where the
/// replacement starts still double-covers that sequence.
///
/// Pure interval math shared by every host write-back path so agent loops
/// and workflow arrays normalize engine intervals identically.
pub fn classify_fold_overlap(
    anchor_start: u64,
    anchor_end: u64,
    start_seq: u64,
    end_seq: u64,
) -> FoldOverlap {
    if anchor_start > anchor_end {
        return FoldOverlap::Covering;
    }
    if anchor_end < start_seq || end_seq < anchor_start {
        return FoldOverlap::Disjoint;
    }
    if anchor_start >= start_seq && anchor_end <= end_seq {
        return FoldOverlap::Contained;
    }
    if anchor_start <= start_seq && anchor_end >= end_seq {
        return FoldOverlap::Covering;
    }
    FoldOverlap::Straddling
}

/// Normalized outcome of snapping an engine interval to the fold table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoldSnap {
    /// Snapped interval after absorbing every straddling segment.
    pub start_seq: u64,
    pub end_seq: u64,
    /// Segment ids the snapped interval now fully covers, in table order.
    /// Both contained and straddling segments land here for pruning.
    pub absorbed: Vec<String>,
    /// Segment ids fully covering the snapped interval. Non-empty means the
    /// engine re-summarized settled content and the host must reject.
    pub covering: Vec<String>,
}

/// Snap an engine interval to the live fold table: expand over straddling
/// segments so the claim matches the summarized content, collect absorbed
/// ids for pruning, and report covering segments for rejection. Iterates to
/// a fixpoint because expanding over one segment can reach the next.
/// Non-sequence anchors are ignored; the input interval is assumed ordered.
pub fn snap_fold_interval(
    anchors: &[Anchor],
    start_seq: u64,
    end_seq: u64,
) -> FoldSnap {
    let mut current = (start_seq, end_seq);
    let mut absorbed: Vec<String> = Vec::new();
    for _ in 0..anchors.len().saturating_add(1) {
        let mut grown = false;
        for anchor in anchors {
            if absorbed.iter().any(|id| id == &anchor.id) {
                continue;
            }
            let Some((anchor_start, anchor_end)) = anchor.seq_range() else {
                continue;
            };
            match classify_fold_overlap(anchor_start, anchor_end, current.0, current.1) {
                FoldOverlap::Disjoint | FoldOverlap::Covering => {}
                FoldOverlap::Contained | FoldOverlap::Straddling => {
                    absorbed.push(anchor.id.clone());
                    current.0 = current.0.min(anchor_start);
                    current.1 = current.1.max(anchor_end);
                    grown = true;
                }
            }
        }
        if !grown {
            break;
        }
    }
    let mut covering = Vec::new();
    for anchor in anchors {
        if absorbed.iter().any(|id| id == &anchor.id) {
            continue;
        }
        let Some((anchor_start, anchor_end)) = anchor.seq_range() else {
            continue;
        };
        if classify_fold_overlap(anchor_start, anchor_end, current.0, current.1)
            == FoldOverlap::Covering
        {
            covering.push(anchor.id.clone());
        }
    }
    FoldSnap {
        start_seq: current.0,
        end_seq: current.1,
        absorbed,
        covering,
    }
}

#[cfg(test)]
mod fold_tests {
    use super::*;

    fn anchor(id: &str, start: u64, end: u64) -> Anchor {
        Anchor {
            id: id.to_string(),
            summary: format!("{id} settled"),
            position: AnchorPosition::SeqRange {
                start_seq: start,
                end_seq: end,
            },
            author: "tester".to_string(),
            created_at: 1,
            origin: AnchorOrigin::Manual,
        }
    }

    #[test]
    fn overlap_classifies_four_relations() {
        assert_eq!(
            classify_fold_overlap(0, 0, 1, 2),
            FoldOverlap::Disjoint
        );
        assert_eq!(
            classify_fold_overlap(1, 2, 0, 3),
            FoldOverlap::Contained
        );
        assert_eq!(
            classify_fold_overlap(0, 1, 1, 2),
            FoldOverlap::Straddling
        );
        assert_eq!(
            classify_fold_overlap(0, 3, 1, 2),
            FoldOverlap::Covering
        );
    }

    #[test]
    fn snap_expands_over_straddlers_and_reports_covering() {
        let anchors = vec![anchor("head", 0, 2), anchor("tail", 5, 6)];
        let snapped = snap_fold_interval(&anchors, 2, 5);
        assert_eq!((snapped.start_seq, snapped.end_seq), (0, 6));
        assert_eq!(snapped.absorbed, vec!["head".to_string(), "tail".to_string()]);
        assert!(snapped.covering.is_empty());
    }

    #[test]
    fn snap_keeps_disjoint_and_flags_covering() {
        let anchors = vec![anchor("wide", 0, 9), anchor("far", 20, 21)];
        let snapped = snap_fold_interval(&anchors, 3, 4);
        assert_eq!((snapped.start_seq, snapped.end_seq), (3, 4));
        assert!(snapped.absorbed.is_empty());
        assert_eq!(snapped.covering, vec!["wide".to_string()]);
    }
}
