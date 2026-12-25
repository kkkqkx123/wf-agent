//! Explicit copy actions for the interactive session controller.
//!
//! Key and `/copy` command handling resolve through the shared pure
//! functions in `tui-core::copy` over segment sources enumerated from
//! the scrollback: assistant rounds (user-bounded, tool rows do not
//! split a turn), user-prompt and reasoning segments plus every fenced
//! code block. The mouse copy glyph resolves payloads through the same
//! segment rules. Tool outputs copy from the
//! stored excerpt, or from the server's spilled full text when protocol
//! coordinates were recorded on the block. Resolved
//! payloads wait as pending requests the shell flushes after the next
//! frame; nothing here touches the terminal.

use std::collections::{HashMap, HashSet};

use tui_core::copy::{
    extract_code_blocks, extract_code_blocks_with_lines, resolve_copy, spec_or_default, CopyPolicy,
    CopyResolution, CopySources, PendingCopy,
};

use crate::transcript::{EntryKind, HistoryLine, Role};

use super::{InteractiveController, InteractiveEvent};

/// Which contiguous scrollback segment class a line belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CopySegmentKind {
    Assistant,
    User,
    Reasoning,
}

/// What the copy glyph at a scrollback entry would copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CopyTargetKind {
    Message,
    Code,
    Tool,
    User,
    Reasoning,
}

/// Inclusive scrollback-index range of one enumerated segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CopySegment {
    kind: CopySegmentKind,
    start: usize,
    end: usize,
}

/// Resolved clipboard payload for one scrollback entry. Tool entries
/// defer to the fetch pipeline instead of carrying text.
pub(crate) enum CopyPayload {
    Ready { text: String, label: String },
    Tool { tool_call_id: String },
}

fn strip_prompt_mark(text: &str) -> &str {
    for mark in ["❯ ", "> ", "❯", ">"] {
        if let Some(rest) = text.strip_prefix(mark) {
            return rest;
        }
    }
    text
}

fn strip_reasoning_mark(text: &str) -> &str {
    for mark in ["💭 ", "💭"] {
        if let Some(rest) = text.strip_prefix(mark) {
            return rest;
        }
    }
    text
}

/// Segment class of one scrollback line, when copyable as a segment,
/// read from the entry category recorded at creation. Tool rows never
/// classify here: tool coverage is resolved before segment
/// classification, and replay tool rows carry no block to fetch.
fn segment_kind_of(line: &HistoryLine) -> Option<CopySegmentKind> {
    match line.kind() {
        EntryKind::Assistant => Some(CopySegmentKind::Assistant),
        EntryKind::User => Some(CopySegmentKind::User),
        EntryKind::Reasoning => Some(CopySegmentKind::Reasoning),
        EntryKind::ToolSummary | EntryKind::ToolBody | EntryKind::Other => None,
    }
}

fn segment_text(lines: &[HistoryLine], segment: &CopySegment) -> String {
    match segment.kind {
        CopySegmentKind::Assistant => lines[segment.start..=segment.end]
            .iter()
            .map(|line| line.source_text())
            .collect::<Vec<_>>()
            .join("\n"),
        CopySegmentKind::User => lines[segment.start..=segment.end]
            .iter()
            .map(|line| strip_prompt_mark(&line.source_text()).to_string())
            .collect::<Vec<_>>()
            .join("\n"),
        // Reasoning rows are consecutive slices of one stream; joining
        // without a separator reconstructs the original text.
        CopySegmentKind::Reasoning => lines[segment.start..=segment.end]
            .iter()
            .map(|line| strip_reasoning_mark(&line.source_text()).to_string())
            .collect(),
    }
}

/// Enumerate every copyable segment in line order.
fn enumerate_segments(lines: &[HistoryLine]) -> Vec<(CopySegment, String)> {
    let kinds: Vec<Option<CopySegmentKind>> = lines.iter().map(segment_kind_of).collect();
    let mut segments = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let Some(kind) = kinds[index] else {
            index += 1;
            continue;
        };
        let start = index;
        while index + 1 < lines.len() && kinds[index + 1] == Some(kind) {
            index += 1;
        }
        let segment = CopySegment {
            kind,
            start,
            end: index,
        };
        let text = segment_text(lines, &segment);
        segments.push((segment, text));
        index += 1;
    }
    segments
}

/// Assistant rounds over enumerated segments: a user segment closes
/// the current round, assistant segments inside one round join with a
/// single newline (tool and reasoning rows between them never enter
/// the message text), and assistants before the first user segment
/// form their own leading round. Empty segments are already filtered
/// by the caller.
fn round_messages(segments: &[(CopySegment, String)]) -> Vec<String> {
    let mut rounds = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for (segment, text) in segments {
        match segment.kind {
            CopySegmentKind::User => {
                if !current.is_empty() {
                    rounds.push(current.join("\n"));
                    current.clear();
                }
            }
            CopySegmentKind::Assistant => current.push(text.as_str()),
            CopySegmentKind::Reasoning => {}
        }
    }
    if !current.is_empty() {
        rounds.push(current.join("\n"));
    }
    rounds
}

/// The assistant round (user prompts as boundaries) containing the
/// entry at `index`, with the same joining rule as `/copy message`.
fn round_text_containing(lines: &[HistoryLine], index: usize) -> Option<String> {
    let segments = enumerate_segments(lines);
    let position = segments.iter().position(|(segment, _)| {
        segment.kind == CopySegmentKind::Assistant && segment.start <= index && index <= segment.end
    })?;
    let mut start = position;
    while start > 0 && segments[start - 1].0.kind != CopySegmentKind::User {
        start -= 1;
    }
    let mut end = position;
    while end + 1 < segments.len() && segments[end + 1].0.kind != CopySegmentKind::User {
        end += 1;
    }
    let texts: Vec<&str> = segments[start..=end]
        .iter()
        .filter(|(segment, text)| {
            segment.kind == CopySegmentKind::Assistant && !text.trim().is_empty()
        })
        .map(|(_, text)| text.as_str())
        .collect();
    if texts.is_empty() {
        None
    } else {
        Some(texts.join("\n"))
    }
}

/// The segment containing `index`, expanded over same-kind neighbors.
fn segment_containing(lines: &[HistoryLine], index: usize) -> Option<CopySegment> {
    let kind = segment_kind_of(lines.get(index)?)?;
    let mut start = index;
    while start > 0 && segment_kind_of(&lines[start - 1]) == Some(kind) {
        start -= 1;
    }
    let mut end = index;
    while end + 1 < lines.len() && segment_kind_of(&lines[end + 1]) == Some(kind) {
        end += 1;
    }
    Some(CopySegment { kind, start, end })
}

/// Fenced block text whose source-line span intersects the entry at
/// `target` inside one assistant segment, when any.
fn assistant_code_block_at(
    lines: &[HistoryLine],
    segment: &CopySegment,
    target: usize,
) -> Option<String> {
    let text = segment_text(lines, segment);
    let spans = extract_code_blocks_with_lines(&text);
    if spans.is_empty() {
        return None;
    }
    let mut line_offset = 0usize;
    for index in segment.start..=segment.end {
        let count = lines[index].text().lines.len();
        let range = (line_offset, line_offset.saturating_add(count));
        line_offset = range.1;
        if index != target || count == 0 {
            continue;
        }
        return spans
            .iter()
            .find(|span| span.start_line < range.1 && range.0 <= span.end_line)
            .map(|span| span.text.clone());
    }
    None
}

impl InteractiveController {
    /// Inject the startup-resolved copy policy.
    pub fn apply_copy_policy(&mut self, policy: CopyPolicy) {
        self.copy_policy = policy;
    }

    /// Inject the selection copy clear behaviour.
    pub fn apply_clear_selection_after_copy(&mut self, clear: bool) {
        self.clear_selection_after_copy = clear;
    }

    /// Drain a queued copy payload, if any.
    pub fn take_pending_copy(&mut self) -> Option<PendingCopy> {
        self.pending_copy.take()
    }

    /// Drain a queued copy failure notice, if any.
    pub fn take_copy_notice(&mut self) -> Option<String> {
        self.pending_copy_notice.take()
    }

    /// Copy with the configured default target (the Ctrl+Y key).
    pub fn request_copy_default(&mut self) {
        self.request_copy_with_arg("");
    }

    /// Copy with an explicit `/copy` argument.
    pub fn request_copy_with_arg(&mut self, arg: &str) {
        if !self.copy_policy.allowed {
            self.pending_copy_notice = Some(self.copy_policy.deny_notice().to_string());
            return;
        }
        let spec = match spec_or_default(arg, self.copy_policy.default_target) {
            Ok(spec) => spec,
            Err(err) => {
                self.pending_copy_notice = Some(err.notice());
                return;
            }
        };
        let (sources, tool_ids) = self.copy_sources();
        match resolve_copy(spec, &sources) {
            Ok(CopyResolution::Ready { text, label }) => self.queue_copy_text(text, label),
            Ok(CopyResolution::ToolFetch { position, label }) => {
                if let Some(tool_call_id) = tool_ids.get(position) {
                    let tool_call_id = tool_call_id.clone();
                    self.request_tool_output_copy(&tool_call_id, label);
                }
            }
            Err(err) => {
                self.pending_copy_notice = Some(err.notice());
            }
        }
    }

    /// Queue one resolved payload for the post-frame flush, or the
    /// empty-entry notice when sanitization leaves nothing.
    fn queue_copy_text(&mut self, text: String, label: String) {
        match crate::terminal::sanitize_copy_text(&text) {
            Some(clean) => {
                self.pending_copy = Some(PendingCopy::new(clean, label));
            }
            None => {
                self.pending_copy_notice =
                    Some(tui_core::copy::CopyResolveError::EmptyReply.notice());
            }
        }
    }

    /// Extract every copy source for resolution plus the parallel
    /// copyable tool ids, oldest first.
    fn copy_sources(&self) -> (CopySources, Vec<String>) {
        let lines = self.scrollback_rows_for_copy();
        let mut sources = CopySources {
            session_id: self.session_id().map(str::to_string),
            ..CopySources::default()
        };
        let segments: Vec<(CopySegment, String)> = enumerate_segments(&lines)
            .into_iter()
            .filter(|(_, text)| !text.trim().is_empty())
            .collect();
        for (segment, text) in &segments {
            match segment.kind {
                CopySegmentKind::Assistant => {
                    sources.code_blocks.extend(extract_code_blocks(text));
                }
                CopySegmentKind::User => sources.users.push(text.clone()),
                CopySegmentKind::Reasoning => sources.reasoning.push(text.clone()),
            }
        }
        sources.messages = round_messages(&segments);
        let mut tool_ids = Vec::new();
        for tool_call_id in &self.tool_order {
            if self
                .tool_blocks
                .get(tool_call_id)
                .is_some_and(|block| block.has_copyable_output())
            {
                tool_ids.push(tool_call_id.clone());
            }
        }
        sources.tool_count = tool_ids.len();
        (sources, tool_ids)
    }

    /// Copy one tool block's output: cached full text when fetched,
    /// a server fetch when protocol coordinates are present, otherwise
    /// the stored excerpt labeled as such.
    pub(crate) fn request_tool_output_copy(&mut self, tool_call_id: &str, label: String) {
        if !self.copy_policy.allowed {
            self.pending_copy_notice = Some(self.copy_policy.deny_notice().to_string());
            return;
        }
        let Some(block) = self.tool_blocks.get(tool_call_id) else {
            self.pending_copy_notice =
                Some("copy: tool output is no longer in this view".to_string());
            return;
        };
        if let Some(full) = block.cached_full_output() {
            let text = block.copy_full_text(full);
            self.queue_copy_text(text, label);
            return;
        }
        // Protocol coordinates mean the server truncated this output and
        // retained the full text: the stored excerpt is never the full
        // output in that case, regardless of local capping. Without
        // coordinates no fetch is ever guessed.
        let Some((iteration, index)) = block.spill_ref() else {
            let text = block.copy_excerpt();
            let label = if block.output_capped() || block.is_replay_excerpt() {
                format!("{label} (excerpt)")
            } else {
                label
            };
            self.queue_copy_text(text, label);
            return;
        };
        if self
            .pending_tool_spill
            .as_ref()
            .is_some_and(|(_, pending_id, _)| pending_id == tool_call_id)
        {
            self.footer.show_notice("fetching full tool output…");
            return;
        }
        self.tool_spill_ticket = self.tool_spill_ticket.wrapping_add(1);
        let ticket = self.tool_spill_ticket;
        self.pending_tool_spill = Some((ticket, tool_call_id.to_string(), label));
        self.footer.show_notice("fetching full tool output…");
        let client = self.client.clone();
        let tx = self.tx.clone();
        let execution_id = self.execution_id.clone();
        tokio::spawn(async move {
            let result = client
                .get_tool_call_spill_text(&execution_id, iteration, index)
                .await
                .map_err(|err| err.to_string());
            let _ = tx.send(InteractiveEvent::ToolSpillReady { ticket, result });
        });
    }

    /// Land one spill fetch: cache the full text on its block and queue
    /// the copy. Stale tickets and vanished blocks drop silently apart
    /// from the fetch state's own notices.
    pub(crate) fn apply_tool_spill_ready(
        &mut self,
        ticket: u64,
        result: Result<Option<String>, String>,
    ) {
        let Some((pending_ticket, tool_call_id, label)) = self.pending_tool_spill.take() else {
            return;
        };
        if pending_ticket != ticket {
            return;
        }
        match result {
            Ok(Some(full)) => {
                // Cheap assertion on the fetched text: the normalized
                // local excerpt must appear inside it. A mismatch means
                // the coordinates pointed at another call; degrade to
                // the excerpt instead of silently copying foreign text.
                let (text, label) = {
                    let Some(block) = self.tool_blocks.get_mut(&tool_call_id) else {
                        self.footer
                            .show_notice("copy: tool output is no longer in this view");
                        return;
                    };
                    if block.excerpt_matches_full(&full) {
                        block.store_full_output(full.clone());
                        (block.copy_full_text(&full), label)
                    } else {
                        (
                            block.copy_excerpt(),
                            format!("{label} (excerpt; coordinate mismatch)"),
                        )
                    }
                };
                if !self.copy_policy.allowed {
                    self.pending_copy_notice = Some(self.copy_policy.deny_notice().to_string());
                    return;
                }
                self.queue_copy_text(text, label);
            }
            Ok(None) => {
                let Some(block) = self.tool_blocks.get(&tool_call_id) else {
                    self.footer
                        .show_notice("copy: tool output is no longer in this view");
                    return;
                };
                let text = block.copy_excerpt();
                if !self.copy_policy.allowed {
                    self.pending_copy_notice = Some(self.copy_policy.deny_notice().to_string());
                    return;
                }
                self.queue_copy_text(text, format!("{label} (excerpt; full output gone)"));
            }
            Err(err) => {
                self.footer
                    .show_notice(format!("fetch full tool output failed: {err}"));
            }
        }
    }

    /// Tool call id owning a scrollback entry (summary or body row),
    /// when the entry sits inside a recorded block's on-screen rows.
    pub(crate) fn tool_covering_index(&self, index: usize) -> Option<String> {
        let summary_seqs: HashSet<u64> = self
            .tool_order
            .iter()
            .filter_map(|id| self.tool_blocks.get(id))
            .map(|block| block.summary_seq)
            .filter(|seq| *seq != 0)
            .collect();
        if summary_seqs.is_empty() {
            return None;
        }
        let mut positions: HashMap<u64, usize> = HashMap::new();
        for (position, row) in self.scrollback.iter().enumerate() {
            if summary_seqs.contains(&row.seq_no()) {
                positions.insert(row.seq_no(), position);
            }
        }
        for tool_call_id in self.tool_order.iter().rev() {
            let Some(block) = self.tool_blocks.get(tool_call_id) else {
                continue;
            };
            if block.summary_seq == 0 {
                continue;
            }
            let Some(&summary_pos) = positions.get(&block.summary_seq) else {
                continue;
            };
            if index >= summary_pos && index < summary_pos + 1 + block.body_len {
                return Some(tool_call_id.clone());
            }
        }
        None
    }

    /// Copy classification for one settled scrollback entry, shared by
    /// hover resolution and click payloads. Tool coverage wins over
    /// segment classification so diff body rows never read as prompts.
    pub(crate) fn copy_target_at_index(&self, index: usize) -> Option<CopyTargetKind> {
        if let Some(tool_call_id) = self.tool_covering_index(index) {
            let copyable = self
                .tool_blocks
                .get(&tool_call_id)
                .is_some_and(|block| block.has_copyable_output());
            return copyable.then_some(CopyTargetKind::Tool);
        }
        let segment = segment_containing(&self.scrollback, index)?;
        Some(match segment.kind {
            CopySegmentKind::User => CopyTargetKind::User,
            CopySegmentKind::Reasoning => CopyTargetKind::Reasoning,
            CopySegmentKind::Assistant => {
                if assistant_code_block_at(&self.scrollback, &segment, index).is_some() {
                    CopyTargetKind::Code
                } else {
                    CopyTargetKind::Message
                }
            }
        })
    }

    /// Resolved payload for the copy glyph on one settled entry.
    pub(crate) fn copy_payload_at_index(&self, index: usize) -> Option<CopyPayload> {
        match self.copy_target_at_index(index)? {
            CopyTargetKind::Tool => {
                let tool_call_id = self.tool_covering_index(index)?;
                Some(CopyPayload::Tool { tool_call_id })
            }
            CopyTargetKind::Message => Some(CopyPayload::Ready {
                text: round_text_containing(&self.scrollback, index)?,
                label: "message".to_string(),
            }),
            CopyTargetKind::Code => {
                let segment = segment_containing(&self.scrollback, index)?;
                let text = assistant_code_block_at(&self.scrollback, &segment, index)?;
                Some(CopyPayload::Ready {
                    text,
                    label: "code block".to_string(),
                })
            }
            CopyTargetKind::User => {
                let segment = segment_containing(&self.scrollback, index)?;
                Some(CopyPayload::Ready {
                    text: segment_text(&self.scrollback, &segment),
                    label: "user prompt".to_string(),
                })
            }
            CopyTargetKind::Reasoning => {
                let segment = segment_containing(&self.scrollback, index)?;
                Some(CopyPayload::Ready {
                    text: segment_text(&self.scrollback, &segment),
                    label: "reasoning".to_string(),
                })
            }
        }
    }

    /// Copy the web conversation link for the active session.
    ///
    /// The address mirrors the web chat route (`/chat?id=<session>`), the
    /// reverse bridge of the web header detail link. The scrollback row
    /// and the notice never depend on the copy gate; only the clipboard
    /// write does, so a denied policy still leaves the address visible.
    pub fn request_web_link(&mut self) {
        let Some(id) = self.session_id().map(str::to_string) else {
            self.footer.show_notice("no active session");
            return;
        };
        let url = format!("/chat?id={id}");
        self.pending_scroll
            .push(HistoryLine::new_role(format!("web: {url}"), Role::Muted));
        if !self.copy_policy.allowed {
            self.footer.show_notice(format!("web: {url}"));
            return;
        }
        match crate::terminal::sanitize_copy_text(&url) {
            Some(clean) => {
                self.pending_copy = Some(PendingCopy::new(clean, "web link"));
                self.footer.show_notice(format!("web: {url}"));
            }
            None => {
                self.pending_copy_notice =
                    Some(tui_core::copy::CopyResolveError::EmptyReply.notice());
            }
        }
    }

    /// Whether `text` is a `/copy` command line.
    pub fn is_copy_command(text: &str) -> bool {
        let trimmed = text.trim();
        trimmed == "/copy" || trimmed.starts_with("/copy ") || trimmed.starts_with("/copy\t")
    }

    /// Handle a `/copy...` composer line. Returns true when consumed.
    pub fn handle_copy_command(&mut self, text: &str) -> bool {
        if !Self::is_copy_command(text) {
            return false;
        }
        let arg = text.trim().strip_prefix("/copy").unwrap_or("").trim();
        self.request_copy_with_arg(arg);
        true
    }

    /// Rows visible to copy: settled scrollback first, then queued rows.
    pub(crate) fn scrollback_rows_for_copy(&self) -> Vec<crate::transcript::HistoryLine> {
        let mut rows = self.scrollback.clone();
        rows.extend(self.pending_scroll.clone());
        rows
    }
}
