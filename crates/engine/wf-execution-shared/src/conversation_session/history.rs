use wf_types::message::{Message, MessageView, ViewSegment};

use super::{ConversationSession, ConversationState, CONVERSATION_CONTEXT_ID};

/// Estimate of a projected view, mirroring [`MessageView::project`] without
/// materializing the projection.
pub(super) fn projected_view_estimate(
    history: &[Message],
    seqs: &[u64],
    view: &MessageView,
    estimator: &wf_llm::TokenEstimator,
) -> u64 {
    match view {
        MessageView::Full => wf_llm::count::estimate_messages_with(history, estimator) as u64,
        MessageView::Compacted { .. } => {
            wf_llm::count::estimate_messages_with(&view.project_with_seqs(history, seqs), estimator)
                as u64
        }
        MessageView::Tail { last_n } => {
            let start = history.len().saturating_sub(*last_n);
            wf_llm::count::estimate_messages_with(&history[start..], estimator) as u64
        }
        MessageView::NoSystem => wf_llm::count::estimate_messages_with(
            &history
                .iter()
                .filter(|m| m.role != wf_types::message::MessageRole::System)
                .cloned()
                .collect::<Vec<_>>(),
            estimator,
        ) as u64,
        MessageView::Range { .. } => {
            wf_llm::count::estimate_messages_with(&view.project_with_seqs(history, seqs), estimator)
                as u64
        }
    }
}

impl ConversationSession {
    pub fn add_message(&mut self, message: Message) {
        // Decision track: incrementally estimate the new message only for
        // the ledger; the hot estimate is refreshed from the projection.
        let estimated =
            wf_llm::count::estimate_message_tokens_with(&message, &self.estimator) as u64;
        self.state
            .ledger
            .append(CONVERSATION_CONTEXT_ID, estimated, 1);
        self.state.seqs.push(self.state.next_seq);
        self.state.next_seq = self.state.next_seq.saturating_add(1);
        self.state.messages.push(message);
        // Block sync skips known summaries internally, so compaction
        // write-backs can append through this path without absorbing
        // their own summaries into the trailing raw block. Single-summary
        // sessions skip the sync entirely: no plan ever reads the table.
        if self.block_tracking_enabled {
            crate::compaction::sync_blocks(
                &mut self.state.compaction,
                &self.state.messages,
                &self.state.seqs,
                &self.estimator,
            );
        }
        // The hot tail always includes later appends: extend a trailing
        // range to the new sequence, or open one after a summary segment.
        if let MessageView::Compacted { segments } = &mut self.state.active_view {
            let new_seq = self.state.next_seq.saturating_sub(1);
            match segments.last_mut() {
                Some(ViewSegment::Range { end_seq, .. }) => *end_seq = new_seq,
                _ => segments.push(ViewSegment::Range {
                    start_seq: new_seq,
                    end_seq: new_seq,
                }),
            }
        }
    }

    /// Destructive-style replacement expressed as a view projection. The
    /// raw history is kept intact (so checkpoints stay replayable and the
    /// operation is reversible); the active view is narrowed to the folded
    /// table with the new auto segment, and the covered interval plus its
    /// archive reference are recorded for audit.
    ///
    /// This is the host-side write-back for `CompactionOutcome::Replace`:
    /// the engine never touches the session, and the host applies the
    /// replacement only after its own shrink-proof gate passes.
    ///
    /// Returns the pruned segment ids on success (`None` when either bound
    /// is not a real session sequence, the interval is inverted, or a
    /// settled segment already covers the interval). Straddling segments are
    /// absorbed by expanding the interval and reported for notification.
    pub fn replace_range_with_view(
        &mut self,
        start_seq: u64,
        end_seq: u64,
        summary: Message,
        archive_ref: &str,
    ) -> Option<Vec<String>> {
        if start_seq > end_seq {
            return None;
        }
        let has_start = self.state.seqs.contains(&start_seq);
        let has_end = self.state.seqs.contains(&end_seq);
        if !has_start || !has_end {
            return None;
        }
        let summary_text = wf_types::message::text_of_content(&summary.content);
        // Normalize the engine interval against the live fold table: absorb
        // straddling segments so the claim matches the summarized content,
        // and reject when a settled segment already covers the interval.
        let snap =
            wf_types::message::anchors::snap_fold_interval(&self.state.anchors, start_seq, end_seq);
        if !snap.covering.is_empty() {
            tracing::warn!(
                start_seq = start_seq,
                end_seq = end_seq,
                covering = ?snap.covering,
                "replacement interval is covered by settled fold segments; rejected"
            );
            return None;
        }
        let (start_seq, end_seq) = (snap.start_seq, snap.end_seq);
        let anchor_id = wf_common::generate_id();
        let mut summary = summary;
        summary.metadata = Some(std::collections::HashMap::from([(
            ANCHOR_ID_METADATA_KEY.to_string(),
            serde_json::Value::String(anchor_id.clone()),
        )]));
        self.state.messages.push(summary);
        self.state.seqs.push(self.state.next_seq);
        self.state.next_seq = self.state.next_seq.saturating_add(1);
        let mut pruned = Vec::new();
        self.state.anchors.retain(|anchor| {
            let absorbed = snap.absorbed.iter().any(|id| id == &anchor.id);
            if absorbed {
                pruned.push(anchor.id.clone());
            }
            !absorbed
        });
        self.state.anchors.push(wf_types::message::Anchor {
            id: anchor_id,
            position: wf_types::message::anchors::AnchorPosition::SeqRange { start_seq, end_seq },
            summary: summary_text,
            author: "system".to_string(),
            created_at: wf_common::now(),
            origin: wf_types::message::anchors::AnchorOrigin::Auto,
        });
        for block in self.state.compaction.blocks.iter_mut() {
            if !block.active {
                continue;
            }
            let overlaps = block
                .spans
                .iter()
                .any(|span| start_seq <= span.end && span.start <= end_seq);
            if overlaps {
                block.active = false;
            }
        }
        self.state.compaction.blocks.retain(|block| block.active);
        self.rebuild_segmented_view();
        self.state.compaction.replacement_archives.push((
            start_seq,
            end_seq,
            archive_ref.to_string(),
        ));
        self.state.ledger.replace(CONVERSATION_CONTEXT_ID);
        self.tracker.reset_preflight_warning();
        Some(pruned)
    }

    /// Whether a replacement covering `[start_seq, end_seq]` may apply
    /// despite a version advance. New appends are strictly tail-only
    /// because sequence numbers are monotonic, so the only unsafe case is
    /// an active handoff: its document leads the view and must not be
    /// displaced by a stale range. Overlapping fold segments are pruned
    /// with notification instead of blocking the rebase.
    pub fn is_rebase_safe_for_range(&self, start_seq: u64, end_seq: u64) -> bool {
        use wf_types::message::CompactionMode;
        if start_seq > end_seq {
            return false;
        }
        if self.state.compaction.mode != CompactionMode::Normal
            || self.state.compaction.handoff_requested
        {
            return false;
        }
        self.state.seqs.contains(&start_seq) && self.state.seqs.contains(&end_seq)
    }

    /// Drop the compressed projection and show the whole history again.
    /// History was never deleted, so undoing compression costs nothing.
    pub fn restore_full_view(&mut self) {
        self.state.active_view = MessageView::Full;
    }

    /// Bound an unbounded view to its recent tail without deleting history.
    /// Reuses the existing tail projection so chat read paths share one
    /// truncation semantic instead of growing a separate mechanism.
    /// Returns the number of messages hidden from the read projection.
    pub fn truncate_view_to_tail(&mut self, last_n: usize) -> usize {
        let before = self.view_messages().len();
        if self.state.messages.is_empty() || last_n == 0 {
            self.state.active_view = MessageView::Full;
            return before.saturating_sub(self.view_messages().len());
        }
        let bounded = last_n.min(self.state.messages.len()).max(1);
        self.state.active_view = MessageView::Tail { last_n: bounded };
        before.saturating_sub(self.view_messages().len())
    }

    /// Token estimate of the current read projection. Budget checks read
    /// this projection, never a cached ledger estimate.
    pub fn view_token_estimate(&self) -> u64 {
        projected_view_estimate(
            &self.state.messages,
            &self.state.seqs,
            &self.state.active_view,
            &self.estimator,
        )
    }

    /// Restore an authoritative history with its view (checkpoint resume
    /// path). The ledger entry is marked dirty so the next read recomputes
    /// the estimate exactly once without deleting checkpointed history.
    pub fn restore_history(&mut self, messages: Vec<Message>, active_view: MessageView) {
        let len = messages.len() as u64;
        self.state.messages = messages;
        self.state.active_view = active_view;
        self.state.seqs = (0..len).collect();
        self.state.next_seq = len;
        // Ledger invalidation: the new content is not estimated here; the
        // next read recomputes lazily (dirty flag), and the version bump
        // invalidates stale emission guards.
        self.state.ledger.replace(CONVERSATION_CONTEXT_ID);
    }

    /// Stable sequence range covered by the current history.
    pub fn seq_range(&self) -> Option<(u64, u64)> {
        let start = *self.state.seqs.first()?;
        let end = *self.state.seqs.last()?;
        Some((start, end))
    }

    /// Next sequence number to assign.
    pub fn next_seq(&self) -> u64 {
        self.state.next_seq
    }

    /// Sequence numbers parallel to `history()`.
    pub fn message_seqs(&self) -> &[u64] {
        &self.state.seqs
    }

    /// Read-only prefix slice up to and including `target_seq`.
    /// Used for replay and for constructing a branch; never mutates self,
    /// so in-place truncation is impossible through this API.
    pub fn prefix_through_seq(&self, target_seq: u64) -> Option<Vec<Message>> {
        let pos = self.state.seqs.iter().position(|s| *s == target_seq)?;
        Some(self.state.messages[..=pos].to_vec())
    }

    /// Build a branch state from a sequence prefix. The returned state keeps
    /// the original coordinates for the prefix and continues allocating fresh
    /// coordinates after it. The live session is untouched.
    pub fn branch_state_through_seq(
        &self,
        target_seq: u64,
        view: MessageView,
    ) -> Option<ConversationState> {
        let pos = self.state.seqs.iter().position(|s| *s == target_seq)?;
        let mut state = self.state.clone();
        state.messages = state.messages[..=pos].to_vec();
        state.seqs = state.seqs[..=pos].to_vec();
        // The caller selects the branch view; block sync rebuilds from the
        // truncated coordinates.
        state.active_view = view;
        state.ledger.replace(CONVERSATION_CONTEXT_ID);
        crate::compaction::rebuild_after_truncate(
            &mut state.compaction,
            &state.messages,
            &state.seqs,
        );
        Some(state)
    }

    /// Full append-only history (checkpointing, auditing, resume output).
    pub fn history(&self) -> &[Message] {
        &self.state.messages
    }

    pub fn messages(&self) -> &[Message] {
        &self.state.messages
    }

    /// Projected messages for LLM request assembly: the summary plus the
    /// tail when compressed, the whole history otherwise. Sequence-aware
    /// views (`Range`) resolve against the session coordinates.
    pub fn view_messages(&self) -> Vec<Message> {
        self.state
            .active_view
            .project_with_seqs(&self.state.messages, &self.state.seqs)
    }

    /// Current read projection (checkpointed alongside the history).
    pub fn active_view(&self) -> &MessageView {
        &self.state.active_view
    }

    /// Projection estimate of the conversation array. Computed on demand
    /// via `stable_projection`; the ledger keeps only the version and the
    /// emission guard. Budget decisions rescan the projection at the call
    /// site and never read a cached estimate.
    pub fn estimated_conversation_tokens(&self) -> u64 {
        crate::context_store::stable_projection(&self.state.messages, &self.estimator)
    }

    /// Current version of the conversation array (ledger).
    pub fn conversation_version(&self) -> u64 {
        crate::context_store::array_version_of(&self.state.ledger, CONVERSATION_CONTEXT_ID)
    }

    /// Whether a compression request may be emitted for the current
    /// conversation version (single-shot guard, checkpointed with the ledger).
    /// Delegates to the shared array guard so the session and the variable
    /// map share one predicate.
    pub fn should_emit_compression(&self, version: u64) -> bool {
        crate::context_store::array_should_emit(
            &self.state.ledger,
            CONVERSATION_CONTEXT_ID,
            version,
        )
    }

    /// Record that a compression request was emitted for this version.
    pub fn mark_compression_emitted(&mut self, version: u64) {
        crate::context_store::array_mark_emitted(
            &mut self.state.ledger,
            CONVERSATION_CONTEXT_ID,
            version,
        );
    }
}

/// Marker key on anchor summary messages, mapping them back to the anchor.
const ANCHOR_ID_METADATA_KEY: &str = "anchor_id";

impl ConversationSession {
    /// Anchor the sequence range to a caller-written summary. The range
    /// must exist, must not overlap an existing anchor, and the summary
    /// must be non-empty: the system never invents segment text. The
    /// summary is appended to history as a system message and the read
    /// projection is rebuilt from the unified fold table. Returns the
    /// anchor id.
    pub fn anchor_range(
        &mut self,
        start_seq: u64,
        end_seq: u64,
        summary: String,
        author: String,
    ) -> Result<String, String> {
        let summary = summary.trim().to_string();
        if summary.is_empty() {
            return Err("anchor summary must not be empty".to_string());
        }
        if start_seq > end_seq {
            return Err("anchor range is inverted".to_string());
        }
        if !self.state.seqs.contains(&start_seq) || !self.state.seqs.contains(&end_seq) {
            return Err("anchor range is not a session sequence range".to_string());
        }
        for anchor in &self.state.anchors {
            if let Some((kept_start, kept_end)) = anchor.seq_range() {
                if start_seq <= kept_end && kept_start <= end_seq {
                    return Err(format!(
                        "anchor range [{start_seq}, {end_seq}] overlaps anchor '{}'",
                        anchor.id
                    ));
                }
            }
        }
        let anchor_id = wf_common::generate_id();
        let mut message = Message::system_text(summary.clone());
        message.metadata = Some(std::collections::HashMap::from([(
            ANCHOR_ID_METADATA_KEY.to_string(),
            serde_json::Value::String(anchor_id.clone()),
        )]));
        let position = wf_types::message::anchors::AnchorPosition::SeqRange { start_seq, end_seq };
        self.state.anchors.push(wf_types::message::Anchor {
            id: anchor_id.clone(),
            position,
            summary,
            author,
            created_at: wf_common::now(),
            origin: wf_types::message::anchors::AnchorOrigin::Manual,
        });
        self.add_message(message);
        self.rebuild_segmented_view();
        Ok(anchor_id)
    }

    /// Drop one anchor. History is append-only so the summary message
    /// stays; the projection falls back to the raw range. Returns whether
    /// an anchor was removed.
    pub fn remove_anchor(&mut self, anchor_id: &str) -> bool {
        let before = self.state.anchors.len();
        self.state.anchors.retain(|anchor| anchor.id != anchor_id);
        if self.state.anchors.len() == before {
            return false;
        }
        self.rebuild_segmented_view();
        true
    }

    /// Folding anchors in creation order, manual and auto sharing one
    /// table. Auto segments are engine-written and pruned by later
    /// replacements; manual segments are caller-written.
    pub fn anchors(&self) -> &[wf_types::message::Anchor] {
        &self.state.anchors
    }

    /// Rebuild the read projection from the unified fold table.
    /// Every history sequence stays covered: gaps between segments fall
    /// back to raw ranges, so a lost summary can hide nothing. With no
    /// anchors the view is the full history.
    pub(crate) fn rebuild_segmented_view(&mut self) {
        use wf_types::message::anchors::AnchorPosition;
        let Some(&latest) = self.state.seqs.iter().max() else {
            self.state.active_view = MessageView::Full;
            return;
        };
        let first = self.state.seqs.iter().min().copied().unwrap_or(0);
        let summary_id_of = |anchor_id: &str| -> Option<String> {
            self.state.messages.iter().find_map(|message| {
                let marked = message
                    .metadata
                    .as_ref()
                    .and_then(|metadata| metadata.get(ANCHOR_ID_METADATA_KEY))
                    .and_then(|value| value.as_str())
                    == Some(anchor_id);
                marked.then(|| message.id.clone())
            })
        };
        let mut ordered: Vec<(u64, u64, String)> = Vec::new();
        for anchor in &self.state.anchors {
            if let AnchorPosition::SeqRange { start_seq, end_seq } = &anchor.position {
                ordered.push((*start_seq, *end_seq, anchor.id.clone()));
            }
        }
        ordered.sort();
        // Summaries of dropped anchors stay in history (append-only) but
        // must not leak into raw ranges: split raw intervals around them.
        let live: std::collections::HashSet<&str> = self
            .state
            .anchors
            .iter()
            .map(|anchor| anchor.id.as_str())
            .collect();
        let orphan_seq: std::collections::HashSet<u64> = self
            .state
            .messages
            .iter()
            .zip(self.state.seqs.iter())
            .filter(|(message, _)| {
                message
                    .metadata
                    .as_ref()
                    .and_then(|metadata| metadata.get(ANCHOR_ID_METADATA_KEY))
                    .and_then(|value| value.as_str())
                    .is_some_and(|id| !live.contains(id))
            })
            .map(|(_, seq)| *seq)
            .collect();
        let mut segments: Vec<ViewSegment> = Vec::new();
        // Emit `[from, to]` as raw ranges with orphan summaries cut out.
        let emit_raw = |from: u64, to: u64, out: &mut Vec<ViewSegment>| {
            let mut run: Option<(u64, u64)> = None;
            let flush = |run: &mut Option<(u64, u64)>, out: &mut Vec<ViewSegment>| {
                if let Some((start, end)) = run.take() {
                    out.push(ViewSegment::Range {
                        start_seq: start,
                        end_seq: end,
                    });
                }
            };
            for seq in from..=to {
                if orphan_seq.contains(&seq) {
                    flush(&mut run, out);
                } else if let Some((_, end)) = run.as_mut() {
                    *end = seq;
                } else {
                    run = Some((seq, seq));
                }
            }
            flush(&mut run, out);
        };
        let mut cursor = first;
        for (start, end, anchor_id) in ordered {
            if end < cursor {
                continue;
            }
            let seg_start = start.max(cursor);
            if seg_start > cursor {
                emit_raw(cursor, seg_start.saturating_sub(1), &mut segments);
            }
            match summary_id_of(&anchor_id) {
                Some(message_id) => segments.push(ViewSegment::Summary { message_id }),
                None => emit_raw(seg_start, end, &mut segments),
            }
            cursor = end.saturating_add(1).max(cursor);
        }
        if cursor <= latest {
            emit_raw(cursor, latest, &mut segments);
        }
        self.state.active_view = if segments.is_empty() {
            MessageView::Full
        } else {
            MessageView::Compacted { segments }
        };
    }
}

impl ConversationSession {
    /// Resolve message ids to their stable sequence range. Both messages
    /// must exist and the range must be ordered; the error names the
    /// offender so the caller can point at it. This is the UI-facing
    /// entrance to [`Self::anchor_range`]: surfaces address messages by
    /// id and never see sequence coordinates.
    pub fn message_seq_range(
        &self,
        start_message_id: Option<&str>,
        end_message_id: &str,
    ) -> Result<(u64, u64), String> {
        let end = self
            .state
            .messages
            .iter()
            .position(|message| message.id == end_message_id)
            .ok_or_else(|| format!("unknown anchor end message '{end_message_id}'"))?;
        let start = match start_message_id {
            None => 0,
            Some(start_id) => self
                .state
                .messages
                .iter()
                .position(|message| message.id == start_id)
                .ok_or_else(|| format!("unknown anchor start message '{start_id}'"))?,
        };
        if start > end {
            return Err("anchor range is inverted".to_string());
        }
        Ok((self.state.seqs[start], self.state.seqs[end]))
    }

    /// Message id at one sequence coordinate. Used to resolve anchor
    /// ranges back to the message ids surfaces display.
    pub fn message_id_of_seq(&self, seq: u64) -> Option<String> {
        self.state
            .seqs
            .iter()
            .position(|candidate| *candidate == seq)
            .and_then(|index| self.state.messages.get(index))
            .map(|message| message.id.clone())
    }
}
