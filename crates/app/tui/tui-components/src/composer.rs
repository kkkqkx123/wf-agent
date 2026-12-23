//! Multiline prompt composer.
//!
//! [`Composer`] is the TUI footer prompt view's text entry: a multiline
//! buffer with a
//! grapheme-aware cursor, soft wrapping on grapheme boundaries, vertical
//! moves keeping the display column, a bounded history (200 entries,
//! oldest-first) with linear recall (Up stops at the oldest entry, Down
//! past the newest restores the stashed draft), a history ghost suffix for
//! non-empty prefixes (newest match wins, suppressed after deletions and
//! while browsing or reverse-searching), an inline `Ctrl+R` reverse search
//! (case-insensitive substring, newest first, Enter accepts without
//! sending, Esc restores), a placeholder for the empty state and
//! character-level editing (insert / backspace / delete / home / end /
//! left / right / up / down).
//!
//! The composer owns no terminal state: `render` draws into a caller-provided
//! ratatui [`Buffer`] with a caller-provided style. History seeding (file
//! tail at startup, replay user prompts later) arrives through [`Composer::seed_older`];
//! every index into the list (browse position, search matches) shifts with it.

use std::cell::Cell;
use std::collections::{HashSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::mention::{
    attachment_style, mention_file_path, mention_style_checked, parse_attachments, parse_mentions,
    AttachmentSpan, Mention, MentionKind,
};

/// Bound of the prompt history ring (aligned with the opencode 200-entry
/// cap; consecutive duplicates are skipped in `submit`).
pub const HISTORY_LIMIT: usize = 200;

/// Placeholder shown while the buffer is empty.
pub const PLACEHOLDER: &str = "Type a message…";

/// A multiline prompt buffer.
#[derive(Debug, Clone)]
pub struct Composer {
    buf: String,
    /// Byte offset of the cursor into `buf`; always on a grapheme boundary.
    cursor: usize,
    /// Retained horizontal anchor from the single-line era. Multiline
    /// rendering wraps instead of scrolling, so this stays at zero.
    scroll_x: Cell<u16>,
    /// Remembered display column for consecutive vertical moves, so a
    /// short row does not collapse the goal column.
    prefer_col: Option<u16>,
    history: VecDeque<String>,
    /// Browse position into `history` while recalling (`None` means the
    /// buffer holds the user's own draft).
    browse: Option<usize>,
    /// Draft saved on the first recall step, restored past the newest entry.
    stash: Option<String>,
    /// Deletion holdback: set by deletions, cleared by insertions, paste,
    /// submit and clear. While set, no ghost suffix is shown.
    suppressed: bool,
    /// Active `Ctrl+R` reverse search; the buffer holds the query while set.
    search: Option<ReverseSearch>,
    /// Optional backing file for cross-process history (best-effort append).
    history_file: Option<PathBuf>,
    /// Selection anchor byte offset. The selection is the ordered span
    /// between anchor and cursor; plain motion clears it.
    anchor: Option<usize>,
    /// Text removed by the most recent kill chord, for yank.
    kill_buffer: String,
    placeholder: &'static str,
}

/// An inline `Ctrl+R` reverse search.
#[derive(Debug, Clone)]
struct ReverseSearch {
    /// Buffer saved when the search opened, restored by Esc.
    draft: String,
    /// Browse position saved when the search opened, restored by Esc.
    draft_browse: Option<usize>,
    /// Matching history indices, newest first.
    matches: Vec<usize>,
    /// Which match is lit (`0` is the newest).
    sel: usize,
}

/// One wrapped row as byte offsets into the composer buffer.
#[derive(Debug, Clone, Copy)]
struct VisualRow {
    start: usize,
    end: usize,
}

/// Newest-first prefix suffix: the rest of the newest history entry that
/// starts with `prefix` and is strictly longer. Pure over the history list.
pub fn history_ghost(prefix: &str, history: &VecDeque<String>) -> Option<String> {
    if prefix.is_empty() {
        return None;
    }
    history
        .iter()
        .rev()
        .find(|entry| entry.starts_with(prefix) && entry.len() > prefix.len())
        .map(|entry| entry[prefix.len()..].to_string())
}

/// Case-insensitive substring matches, newest first, each distinct text once
/// (kept where it was said last). Empty query matches nothing.
pub fn history_search_matches(history: &VecDeque<String>, query: &str) -> Vec<usize> {
    if query.is_empty() {
        return Vec::new();
    }
    let needle = query.to_lowercase();
    let mut seen = HashSet::new();
    history
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, entry)| entry.to_lowercase().contains(&needle))
        .filter(|(_, entry)| seen.insert(entry.as_str()))
        .map(|(i, _)| i)
        .collect()
}

/// Default backing file for cross-process prompt history.
pub fn default_history_path() -> Option<PathBuf> {
    let base = std::env::var("XDG_STATE_HOME")
        .map(PathBuf::from)
        .ok()
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|home| PathBuf::from(home).join(".local").join("state"))
        })?;
    Some(base.join("wf").join("tui_history"))
}

/// Best-effort tail of a plain-text history file (one prompt per line).
/// A missing or unreadable file reads as empty.
pub fn read_history_tail(path: &Path, limit: usize) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let tail = lines.len().saturating_sub(limit);
    lines[tail..].iter().map(|s| s.to_string()).collect()
}

/// Best-effort append of one history line (creates parent dirs on first use).
fn append_history_line(path: &Path, line: &str) {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        use std::io::Write as _;
        let _ = writeln!(file, "{line}");
    }
}

impl Default for Composer {
    fn default() -> Self {
        Self {
            buf: String::new(),
            cursor: 0,
            scroll_x: Cell::new(0),
            prefer_col: None,
            history: VecDeque::new(),
            browse: None,
            stash: None,
            suppressed: false,
            search: None,
            history_file: None,
            anchor: None,
            kill_buffer: String::new(),
            placeholder: PLACEHOLDER,
        }
    }
}

impl Composer {
    /// New empty composer with the default placeholder.
    pub fn new() -> Self {
        Self {
            placeholder: PLACEHOLDER,
            ..Self::default()
        }
    }

    /// The current buffer content.
    pub fn content(&self) -> &str {
        &self.buf
    }

    /// Whether the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Replace the whole buffer (cursor moves to the end). Counts as fresh
    /// typing: leaves browsing and search, clears the deletion holdback.
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.anchor = None;
        self.buf = text.into();
        self.cursor = self.buf.len();
        self.scroll_x.set(0);
        self.prefer_col = None;
        self.browse = None;
        self.stash = None;
        self.suppressed = false;
        self.search = None;
    }

    /// Insert a single character at the cursor. Typing leaves browsing,
    /// clears the deletion holdback; while searching it extends the query.
    pub fn insert_char(&mut self, c: char) {
        if self.search.is_some() {
            self.search_push_char(c);
            return;
        }
        self.delete_selection();
        self.leave_browsing();
        self.suppressed = false;
        self.prefer_col = None;
        self.cursor = self.snap_outside_placeholders(self.cursor);
        self.buf.insert(self.cursor, c);
        self.cursor += c.len_utf8();
    }

    /// Insert a string at the cursor (bracketed paste / mention insert).
    /// Paste counts as typing: leaves browsing, clears the holdback; while
    /// searching it extends the query.
    pub fn insert_text(&mut self, text: &str) {
        if self.search.is_some() {
            self.search_push_text(text);
            return;
        }
        self.delete_selection();
        self.leave_browsing();
        self.suppressed = false;
        self.prefer_col = None;
        self.cursor = self.snap_outside_placeholders(self.cursor);
        self.buf.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    /// Delete the grapheme before the cursor. Deletions hold the ghost back
    /// until the next insertion; typing position leaves browsing.
    pub fn backspace(&mut self) {
        if self.search.is_some() {
            self.search_backspace();
            return;
        }
        if self.delete_selection() {
            return;
        }
        self.leave_browsing();
        self.suppressed = true;
        self.prefer_col = None;
        if let Some(range) = self.semantic_range_ending_at(self.cursor) {
            self.buf.drain(range.clone());
            self.cursor = range.start;
            // A trailing space after a completed mention or placeholder
            // belongs to the unit, matching the insert trailing space.
            if self.buf[self.cursor..].starts_with(' ') {
                self.buf.drain(self.cursor..self.cursor + 1);
            }
            return;
        }
        if let Some((len, _)) = self.grapheme_before() {
            self.buf.drain(self.cursor - len..self.cursor);
            self.cursor -= len;
        }
    }

    /// Delete the grapheme at the cursor (same holdback as backspace).
    pub fn delete_forward(&mut self) {
        if self.search.is_some() {
            return;
        }
        if self.delete_selection() {
            return;
        }
        self.leave_browsing();
        self.suppressed = true;
        self.prefer_col = None;
        if let Some(range) = self.semantic_range_starting_at(self.cursor) {
            let mut end = range.end;
            if self.buf[end..].starts_with(' ') {
                end += 1;
            }
            self.buf.drain(range.start..end);
            self.cursor = range.start;
            return;
        }
        if let Some((len, _)) = self.grapheme_after() {
            self.buf.drain(self.cursor..self.cursor + len);
        }
    }

    /// Delete the word or semantic unit before the cursor. Mentions and
    /// staged placeholders count as one unit so a single chord clears
    /// the whole reference.
    pub fn delete_prev_word(&mut self) {
        if self.search.is_some() {
            self.search_backspace();
            return;
        }
        if self.cut_selection().is_some() {
            self.suppressed = true;
            return;
        }
        self.leave_browsing();
        self.suppressed = true;
        self.prefer_col = None;
        if let Some(range) = self.semantic_range_ending_at(self.cursor) {
            let mut killed = self.buf[range.clone()].to_string();
            self.buf.drain(range.clone());
            self.cursor = range.start;
            if self.buf[self.cursor..].starts_with(' ') {
                killed.push(' ');
                self.buf.drain(self.cursor..self.cursor + 1);
            }
            self.kill_buffer = killed;
            return;
        }
        let start = word_start_before(&self.buf, self.cursor);
        if start < self.cursor {
            self.kill_buffer = self.buf[start..self.cursor].to_string();
            self.buf.drain(start..self.cursor);
            self.cursor = start;
        }
    }

    /// Delete to the start of the current line, storing the removed
    /// text in the kill buffer. A semantic unit ending at the cursor
    /// is removed whole first, mirroring the end-of-line kill.
    pub fn delete_to_start_of_line(&mut self) {
        if self.search.is_some() {
            return;
        }
        if self.cut_selection().is_some() {
            self.suppressed = true;
            return;
        }
        self.leave_browsing();
        self.suppressed = true;
        self.prefer_col = None;
        let mut killed = String::new();
        if let Some(range) = self.semantic_range_ending_at(self.cursor) {
            killed.push_str(&self.buf[range.clone()]);
            self.buf.drain(range.clone());
            self.cursor = range.start;
            if self.buf[self.cursor..].starts_with(' ') {
                killed.push(' ');
                self.buf.drain(self.cursor..self.cursor + 1);
            }
        }
        let line_start = self.buf[..self.cursor]
            .rfind('\n')
            .map(|pos| pos + 1)
            .unwrap_or(0);
        if self.cursor > line_start {
            let prefix: String = self.buf[line_start..self.cursor].to_string();
            killed = format!("{prefix}{killed}");
            self.buf.drain(line_start..self.cursor);
            self.cursor = line_start;
        }
        if !killed.is_empty() {
            self.kill_buffer = killed;
        }
    }

    /// Delete to the end of the current line, used by the kill-line chord.
    /// A semantic unit straddling the cursor is removed whole so the
    /// line kill never leaves a half reference behind.
    pub fn delete_to_end_of_line(&mut self) {
        if self.search.is_some() {
            return;
        }
        if self.cut_selection().is_some() {
            self.suppressed = true;
            return;
        }
        self.leave_browsing();
        self.suppressed = true;
        self.prefer_col = None;
        let mut killed = String::new();
        if let Some(range) = self.semantic_range_starting_at(self.cursor) {
            let mut end = range.end;
            if self.buf[end..].starts_with(' ') {
                end += 1;
            }
            killed.push_str(&self.buf[range.start..end]);
            self.buf.drain(range.start..end);
            self.cursor = range.start;
            // Fall through to clear the rest of the line as well.
        }
        let cursor = self.cursor;
        let tail = &self.buf[cursor..];
        let line_end = tail
            .find('\n')
            .map(|pos| cursor + pos)
            .unwrap_or(self.buf.len());
        if line_end > cursor {
            killed.push_str(&self.buf[cursor..line_end]);
            self.buf.drain(cursor..line_end);
        }
        if !killed.is_empty() {
            self.kill_buffer = killed;
        }
    }

    /// Delete the word or semantic unit at the cursor.
    pub fn delete_next_word(&mut self) {
        if self.search.is_some() {
            return;
        }
        if self.cut_selection().is_some() {
            self.suppressed = true;
            return;
        }
        self.leave_browsing();
        self.suppressed = true;
        self.prefer_col = None;
        if let Some(range) = self.semantic_range_starting_at(self.cursor) {
            let mut end = range.end;
            if self.buf[end..].starts_with(' ') {
                end += 1;
            }
            self.kill_buffer = self.buf[range.start..end].to_string();
            self.buf.drain(range.start..end);
            self.cursor = range.start;
            return;
        }
        let end = word_end_after(&self.buf, self.cursor);
        if end > self.cursor {
            self.kill_buffer = self.buf[self.cursor..end].to_string();
            self.buf.drain(self.cursor..end);
        }
    }

    /// Move one grapheme left, clearing any selection.
    pub fn move_left(&mut self) {
        self.anchor = None;
        self.step_left();
    }

    fn step_left(&mut self) {
        self.prefer_col = None;
        if let Some(span) = parse_attachments(&self.buf)
            .into_iter()
            .find(|span| span.range.start < self.cursor && self.cursor <= span.range.end)
        {
            self.cursor = span.range.start;
            return;
        }
        if let Some((len, _)) = self.grapheme_before() {
            self.cursor -= len;
        }
    }

    /// Move one grapheme right, clearing any selection.
    pub fn move_right(&mut self) {
        self.anchor = None;
        self.step_right();
    }

    fn step_right(&mut self) {
        self.prefer_col = None;
        if let Some(span) = parse_attachments(&self.buf)
            .into_iter()
            .find(|span| span.range.start <= self.cursor && self.cursor < span.range.end)
        {
            self.cursor = span.range.end;
            return;
        }
        if let Some((len, _)) = self.grapheme_after() {
            self.cursor += len;
        }
    }

    /// Move to the start of the buffer, clearing any selection.
    pub fn home(&mut self) {
        self.anchor = None;
        self.prefer_col = None;
        self.cursor = 0;
    }

    /// Move to the end of the buffer, clearing any selection.
    pub fn end(&mut self) {
        self.anchor = None;
        self.prefer_col = None;
        self.cursor = self.buf.len();
    }

    /// Ordered selection span between anchor and cursor, if the two
    /// differ. Offsets are clamped to the buffer.
    pub fn selection_range(&self) -> Option<Range<usize>> {
        let anchor = self.anchor?.min(self.buf.len());
        let cursor = self.cursor.min(self.buf.len());
        if anchor == cursor {
            return None;
        }
        Some(anchor.min(cursor)..anchor.max(cursor))
    }

    /// Whether a non-empty selection exists.
    pub fn has_selection(&self) -> bool {
        self.selection_range().is_some()
    }

    /// Byte range expanded so every placeholder the raw selection touches
    /// is included whole instead of being cut at an arbitrary character.
    fn atomic_range(&self, range: Range<usize>) -> Range<usize> {
        let mut lo = range.start.min(self.buf.len());
        let mut hi = range.end.min(self.buf.len());
        for span in parse_attachments(&self.buf) {
            if span.range.start < hi && span.range.end > lo {
                lo = lo.min(span.range.start);
                hi = hi.max(span.range.end);
            }
        }
        lo..hi
    }

    /// Whether a byte offset falls strictly inside a placeholder label.
    fn snap_outside_placeholders(&self, byte: usize) -> usize {
        let at = byte.min(self.buf.len());
        for span in parse_attachments(&self.buf) {
            if at > span.range.start && at < span.range.end {
                return span.range.end;
            }
        }
        at
    }

    /// Selected text, empty when there is no selection. A selection that
    /// touches a staged placeholder expands to cover the whole label.
    pub fn selected_text(&self) -> String {
        match self.selection_range() {
            Some(range) => {
                let range = self.atomic_range(range);
                self.buf[range].to_string()
            }
            None => String::new(),
        }
    }

    /// Drop the selection anchor without moving the cursor.
    pub fn clear_selection(&mut self) {
        self.anchor = None;
    }

    fn begin_selection(&mut self) {
        if self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
    }

    fn finish_selection(&mut self) {
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
    }

    /// Extend the selection one grapheme left.
    pub fn select_left(&mut self) {
        self.begin_selection();
        self.step_left();
        self.finish_selection();
    }

    /// Extend the selection one grapheme right.
    pub fn select_right(&mut self) {
        self.begin_selection();
        self.step_right();
        self.finish_selection();
    }

    /// Extend the selection to the start of the buffer.
    pub fn select_home(&mut self) {
        self.begin_selection();
        self.prefer_col = None;
        self.cursor = 0;
        self.finish_selection();
    }

    /// Extend the selection to the end of the buffer.
    pub fn select_end(&mut self) {
        self.begin_selection();
        self.prefer_col = None;
        self.cursor = self.buf.len();
        self.finish_selection();
    }

    /// Extend the selection one visual row up.
    pub fn select_up(&mut self, width: u16) {
        self.begin_selection();
        self.move_up(width);
        self.finish_selection();
    }

    /// Extend the selection one visual row down.
    pub fn select_down(&mut self, width: u16) {
        self.begin_selection();
        self.move_down(width);
        self.finish_selection();
    }

    /// Select an exact byte range (word / whole-buffer from clicks).
    pub fn select_range(&mut self, start: usize, end: usize) {
        let lo = self.snap_to_boundary(start.min(end));
        let hi = self.snap_to_boundary(end.max(start));
        self.set_cursor(hi);
        self.anchor = (lo != hi).then_some(lo);
    }

    /// Select the whole buffer.
    pub fn select_all(&mut self) {
        self.select_range(0, self.buf.len());
    }

    /// Delete the selection, returning whether anything was removed.
    /// Plain deletion does not touch the kill buffer.
    pub fn delete_selection(&mut self) -> bool {
        let Some(range) = self.selection_range() else {
            return false;
        };
        let range = self.atomic_range(range);
        self.buf.drain(range.clone());
        self.cursor = range.start;
        self.anchor = None;
        self.suppressed = true;
        true
    }

    /// Cut the selection into the kill buffer, returning its text.
    pub fn cut_selection(&mut self) -> Option<String> {
        let text = self.selected_text();
        if text.is_empty() {
            return None;
        }
        let removed = self.delete_selection();
        if !removed {
            return None;
        }
        self.kill_buffer = text.clone();
        self.suppressed = true;
        Some(text)
    }

    /// Whether a yank is available.
    pub fn has_kill(&self) -> bool {
        !self.kill_buffer.is_empty()
    }

    /// Insert the kill buffer at the cursor, replacing any selection.
    /// Returns whether anything was yanked.
    pub fn yank(&mut self) -> bool {
        if self.kill_buffer.is_empty() {
            return false;
        }
        let text = self.kill_buffer.clone();
        self.insert_text(&text);
        true
    }

    /// Number of history entries retained.
    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    /// Retained history, oldest first.
    pub fn history_entries(&self) -> Vec<String> {
        self.history.iter().cloned().collect()
    }

    /// Whether a recall session is showing a history entry.
    pub fn browsing(&self) -> bool {
        self.browse.is_some()
    }

    /// Whether the cursor sits at the end of the buffer.
    pub fn is_at_end(&self) -> bool {
        self.cursor == self.buf.len()
    }

    /// The ghost suffix for the current buffer: the rest of the newest
    /// history entry with the buffer as prefix. Empty while suppressed,
    /// while browsing, while searching, for empty input, exact repeats and
    /// misses. The single question both drawing and keys ask.
    pub fn ghost(&self) -> Option<String> {
        if self.suppressed || self.search.is_some() || self.browse.is_some() {
            return None;
        }
        history_ghost(&self.buf, &self.history)
    }

    /// Take the ghost into the buffer when the cursor is at the end.
    /// Returns whether anything was taken (the caller's cue that Right
    /// meant "accept" rather than "move").
    pub fn accept_ghost(&mut self) -> bool {
        if !self.is_at_end() {
            return false;
        }
        let Some(rest) = self.ghost() else {
            return false;
        };
        self.buf.push_str(&rest);
        self.cursor = self.buf.len();
        true
    }

    /// Whether a reverse search is open (the buffer holds the query).
    pub fn search_active(&self) -> bool {
        self.search.is_some()
    }

    /// Number of search matches (0 when closed).
    pub fn search_match_count(&self) -> usize {
        self.search.as_ref().map(|s| s.matches.len()).unwrap_or(0)
    }

    /// Lit search match text, if any.
    pub fn search_selected_text(&self) -> Option<String> {
        let search = self.search.as_ref()?;
        let index = *search.matches.get(search.sel)?;
        self.history.get(index).cloned()
    }

    /// `(selected_position_1_based, match_count)` for the shoulder counter.
    pub fn search_position(&self) -> Option<(usize, usize)> {
        let search = self.search.as_ref()?;
        if search.matches.is_empty() {
            return None;
        }
        Some((search.sel + 1, search.matches.len()))
    }

    /// Open a reverse search, setting the draft aside. Nothing matches until
    /// something is typed; the buffer becomes the query.
    pub fn begin_search(&mut self) {
        if self.search.is_some() {
            return;
        }
        let mut search = ReverseSearch {
            draft: std::mem::take(&mut self.buf),
            draft_browse: self.browse.take(),
            matches: Vec::new(),
            sel: 0,
        };
        self.stash = None;
        self.rematch_search(&mut search);
        self.search = Some(search);
    }

    /// Extend the query by one character (newest match lit).
    pub fn search_push_char(&mut self, c: char) {
        if let Some(mut search) = self.search.take() {
            search_query_push(&mut self.buf, &mut self.cursor, c);
            self.rematch_search(&mut search);
            self.search = Some(search);
        }
    }

    /// Extend the query by pasted text (newest match lit).
    pub fn search_push_text(&mut self, text: &str) {
        if let Some(mut search) = self.search.take() {
            let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            self.buf.push_str(&normalized);
            self.cursor = self.buf.len();
            self.rematch_search(&mut search);
            self.search = Some(search);
        }
    }

    /// Shorten the query by one character and match again.
    pub fn search_backspace(&mut self) {
        if let Some(mut search) = self.search.take() {
            search_query_pop(&mut self.buf, &mut self.cursor);
            self.rematch_search(&mut search);
            self.search = Some(search);
        }
    }

    /// Light the next older match (stays at the oldest, never wraps).
    pub fn search_older(&mut self) {
        if let Some(search) = self.search.as_mut() {
            search.sel = (search.sel + 1).min(search.matches.len().saturating_sub(1));
        }
    }

    /// Light the next newer match (stays at the newest).
    pub fn search_newer(&mut self) {
        if let Some(search) = self.search.as_mut() {
            search.sel = search.sel.saturating_sub(1);
        }
    }

    /// Accept the lit match into the buffer (caret at the end) and close.
    /// With nothing lit the query stays as typed. Returns whether a match
    /// was taken.
    pub fn search_accept(&mut self) -> bool {
        let Some(search) = self.search.take() else {
            return false;
        };
        if let Some(index) = search.matches.get(search.sel).copied() {
            if let Some(entry) = self.history.get(index).cloned() {
                self.buf = entry;
                self.cursor = self.buf.len();
                self.scroll_x.set(0);
                return true;
            }
        }
        false
    }

    /// Close the search and give back the draft saved on open.
    pub fn search_cancel(&mut self) {
        let Some(search) = self.search.take() else {
            return;
        };
        self.buf = search.draft;
        self.cursor = self.buf.len();
        self.browse = search.draft_browse;
        self.scroll_x.set(0);
    }

    /// Prepend older entries (oldest first) for seeding: file tails at
    /// startup, replay user prompts later. Lines already present are
    /// dropped, the cap is enforced from the front, and every index into
    /// the list (browse position, search matches) shifts. Returns whether
    /// anything was added.
    pub fn seed_older(&mut self, older: Vec<String>) -> bool {
        let already: HashSet<&str> = self.history.iter().map(String::as_str).collect();
        let fresh: Vec<String> = older
            .into_iter()
            .map(|line| line.trim().to_string())
            .filter(|line| !line.is_empty() && !already.contains(line.as_str()))
            .collect();
        if fresh.is_empty() {
            return false;
        }
        let grew = fresh.len();
        for line in fresh.into_iter().rev() {
            self.history.push_front(line);
        }
        while self.history.len() > HISTORY_LIMIT {
            self.history.pop_front();
        }
        if let Some(at) = self.browse.as_mut() {
            *at = (*at + grew).min(self.history.len().saturating_sub(1));
        }
        if let Some(search) = self.search.as_mut() {
            for at in search.matches.iter_mut() {
                *at += grew;
            }
            if let Some(at) = search.draft_browse.as_mut() {
                *at += grew;
            }
            search.matches.retain(|at| *at < self.history.len());
            search.sel = search.sel.min(search.matches.len().saturating_sub(1));
        }
        true
    }

    /// Point the composer at a backing history file: the tail is loaded
    /// immediately (best-effort) and later submits append to it.
    pub fn set_history_file(&mut self, path: PathBuf) {
        let tail = read_history_tail(&path, HISTORY_LIMIT);
        if !tail.is_empty() {
            self.seed_older(tail);
        }
        self.history_file = Some(path);
    }

    /// Remove entry by 1-based number (oldest first). Returns the removed
    /// text. Recall positions are reset and the file is rewritten.
    pub fn remove_number(&mut self, number: usize) -> Option<String> {
        let index = number.checked_sub(1)?;
        let removed = self.history.remove(index)?;
        self.after_history_edit();
        Some(removed)
    }

    /// Drop all entries and truncate the backing file, if any.
    pub fn clear_history(&mut self) {
        self.history.clear();
        self.after_history_edit();
    }

    /// Drop the newest entry when it equals `text`. History management
    /// commands are recorded by `submit` before dispatch sees them; the
    /// dispatcher calls this to keep its own command out of history.
    pub fn discard_newest_if(&mut self, text: &str) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        if self.history.back().map(String::as_str) != Some(trimmed) {
            return false;
        }
        self.history.pop_back();
        self.after_history_edit();
        true
    }

    /// Remove the entry the composer currently points at: the lit
    /// reverse-search match when searching, else the browsed entry.
    /// Returns the 1-based number and text of the removed entry.
    /// Browsing continues on the newest remaining entry, or falls back to
    /// the stashed draft when nothing remains.
    pub fn forget_pointed(&mut self) -> Option<(usize, String)> {
        let at = if self.search.is_some() {
            let search = self.search.as_ref()?;
            *search.matches.get(search.sel)?
        } else {
            self.browse?
        };
        let removed = self.history.remove(at)?;
        self.rewrite_history_file();
        if let Some(mut search) = self.search.take() {
            if let Some(draft_at) = search.draft_browse.as_mut() {
                if *draft_at == at {
                    search.draft_browse = None;
                } else if *draft_at > at {
                    *draft_at -= 1;
                }
            }
            self.rematch_search(&mut search);
            self.search = Some(search);
        } else if self.history.is_empty() {
            self.browse = None;
            let draft = self.stash.take().unwrap_or_default();
            self.buf = draft;
            self.cursor = self.buf.len();
            self.scroll_x.set(0);
            self.prefer_col = None;
        } else {
            let at = at.min(self.history.len() - 1);
            self.browse = Some(at);
            self.show_entry_at_start(at);
        }
        Some((at + 1, removed))
    }

    /// Persist the list and drop recall positions invalidated by an edit.
    fn after_history_edit(&mut self) {
        self.rewrite_history_file();
        self.browse = None;
        self.stash = None;
        if let Some(mut search) = self.search.take() {
            self.rematch_search(&mut search);
            self.search = Some(search);
        }
    }

    /// Best-effort full rewrite of the backing file from memory. Removal
    /// paths use this; the append-only fast path in `submit` stays untouched.
    fn rewrite_history_file(&self) {
        let Some(path) = self.history_file.clone() else {
            return;
        };
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let mut body = String::new();
        for entry in &self.history {
            body.push_str(entry);
            body.push('\n');
        }
        let _ = std::fs::write(&path, body);
    }

    /// Back one entry in the history, stashing the draft on the way in.
    /// Stops at the oldest entry (linear, never wraps). Restores with the
    /// cursor at the buffer start so a further Up keeps walking older.
    pub fn history_prev(&mut self) {
        if self.search.is_some() || self.history.is_empty() {
            return;
        }
        let at = match self.browse {
            None => {
                self.stash = Some(std::mem::take(&mut self.buf));
                self.history.len() - 1
            }
            Some(0) => return,
            Some(i) => i - 1,
        };
        self.browse = Some(at);
        self.show_entry_at_start(at);
    }

    /// Forward one entry, and out the far side to the stashed draft.
    /// Restores entries with the cursor at the buffer end so a further
    /// Down keeps walking newer.
    pub fn history_next(&mut self) {
        if self.search.is_some() {
            return;
        }
        let Some(at) = self.browse else {
            return;
        };
        if at + 1 < self.history.len() {
            self.browse = Some(at + 1);
            self.show_entry_at_end(at + 1);
        } else {
            self.browse = None;
            let draft = self.stash.take().unwrap_or_default();
            self.buf = draft;
            self.cursor = self.buf.len();
            self.scroll_x.set(0);
            self.prefer_col = None;
        }
    }

    /// Commit the buffer: record it in the history (dedup against the newest
    /// entry, empty inputs are skipped), clear the buffer and return the
    /// submitted text. While searching, accept instead of sending so Enter
    /// never fires the query as a prompt.
    pub fn submit(&mut self) -> Option<String> {
        if self.search.is_some() {
            self.search_accept();
            return None;
        }
        let text = self.buf.trim().to_string();
        self.record_history(&text);
        self.clear();
        (!text.is_empty()).then_some(text)
    }

    /// Archive a non-empty trimmed draft into the history (dedup against
    /// the newest entry), including the best-effort file append.
    fn record_history(&mut self, text: &str) {
        if !text.is_empty() && self.history.back().map(String::as_str) != Some(text) {
            if self.history.len() == HISTORY_LIMIT {
                self.history.pop_front();
            }
            self.history.push_back(text.to_string());
            if let Some(path) = self.history_file.clone() {
                append_history_line(&path, text);
            }
        }
    }

    /// Clear the whole buffer, archiving the current draft into the history
    /// first when it holds text, so an accidental clear stays recoverable.
    /// While searching, leave the buffer untouched so the query is not lost.
    pub fn clear_all(&mut self) {
        if self.search.is_some() {
            return;
        }
        let text = self.buf.trim().to_string();
        self.record_history(&text);
        self.clear();
    }

    /// Clear the buffer and reset the cursor / scroll.
    pub fn clear(&mut self) {
        self.anchor = None;
        self.buf.clear();
        self.cursor = 0;
        self.scroll_x.set(0);
        self.prefer_col = None;
        self.browse = None;
        self.stash = None;
        self.suppressed = false;
        self.search = None;
    }

    /// Whether the cursor sits at the start of the buffer.
    pub fn is_at_start(&self) -> bool {
        self.cursor == 0
    }

    /// Cursor position in the buffer as a byte offset.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Character before the cursor, if any.
    pub fn char_before_cursor(&self) -> Option<char> {
        self.buf[..self.cursor].chars().next_back()
    }

    /// Number of visual rows for `width`, counting logical newlines and
    /// soft wraps on grapheme boundaries. Empty input still needs one row.
    pub fn visual_row_count(&self, width: u16) -> usize {
        self.visual_rows(width).len().max(1)
    }

    /// Visual row index holding the cursor for `width`.
    pub fn cursor_visual_row(&self, width: u16) -> usize {
        self.cursor_visual_index(width)
    }

    /// Whether the cursor sits on the first visual row.
    pub fn is_on_first_visual_row(&self, width: u16) -> bool {
        self.cursor_visual_index(width) == 0
    }

    /// Whether the cursor sits on the last visual row.
    pub fn is_on_last_visual_row(&self, width: u16) -> bool {
        let rows = self.visual_rows(width);
        self.cursor_visual_index_for_rows(&rows) + 1 >= rows.len().max(1)
    }

    /// Move one visual row up, keeping the display column across short
    /// rows. Returns whether the cursor moved.
    pub fn move_up(&mut self, width: u16) -> bool {
        let rows = self.visual_rows(width);
        if rows.len() <= 1 {
            return false;
        }
        let idx = self.cursor_visual_index_for_rows(&rows);
        if idx == 0 {
            return false;
        }
        let current_col = self.buf[rows[idx].start..self.cursor].width() as u16;
        let goal = self.prefer_col.unwrap_or(current_col);
        let target = &rows[idx - 1];
        let next = Self::byte_for_column(&self.buf, target, goal);
        self.cursor = self.snap_outside_placeholders(next);
        self.prefer_col = Some(goal);
        self.scroll_x.set(0);
        true
    }

    /// Move one visual row down, keeping the display column across short
    /// rows. Returns whether the cursor moved.
    pub fn move_down(&mut self, width: u16) -> bool {
        let rows = self.visual_rows(width);
        if rows.len() <= 1 {
            return false;
        }
        let idx = self.cursor_visual_index_for_rows(&rows);
        if idx + 1 >= rows.len() {
            return false;
        }
        let current_col = self.buf[rows[idx].start..self.cursor].width() as u16;
        let goal = self.prefer_col.unwrap_or(current_col);
        let target = &rows[idx + 1];
        let next = Self::byte_for_column(&self.buf, target, goal);
        self.cursor = self.snap_outside_placeholders(next);
        self.prefer_col = Some(goal);
        self.scroll_x.set(0);
        true
    }

    /// Column (0-based) at which the cursor is drawn for the given area
    /// width, after re-anchoring the horizontal scroll.
    pub fn cursor_col(&self, width: u16) -> u16 {
        self.update_scroll(width);
        let before = self.buf[..self.cursor].width() as u16;
        before.saturating_sub(self.scroll_x.get())
    }

    /// Typing takes ownership of the buffer: leave any recall session and
    /// drop the stashed draft. There is only one thing being composed.
    fn leave_browsing(&mut self) {
        self.browse = None;
        self.stash = None;
    }

    /// Show history entry `at` with the cursor at the buffer start.
    fn show_entry_at_start(&mut self, at: usize) {
        if let Some(entry) = self.history.get(at).cloned() {
            self.buf = entry;
            self.cursor = 0;
            self.scroll_x.set(0);
            self.prefer_col = None;
        }
    }

    /// Show history entry `at` with the cursor at the buffer end.
    fn show_entry_at_end(&mut self, at: usize) {
        if let Some(entry) = self.history.get(at).cloned() {
            self.buf = entry;
            self.cursor = self.buf.len();
            self.scroll_x.set(0);
            self.prefer_col = None;
        }
    }

    /// One visual row as byte offsets into `buf` (newline excluded).
    fn visual_rows(&self, width: u16) -> Vec<VisualRow> {
        let width = width.max(1);
        if self.buf.is_empty() {
            return vec![VisualRow { start: 0, end: 0 }];
        }
        let mut rows = Vec::new();
        let mut line_start = 0usize;
        for part in self.buf.split('\n') {
            let line_end = line_start + part.len();
            if part.is_empty() {
                rows.push(VisualRow {
                    start: line_start,
                    end: line_start,
                });
            } else {
                let mut chunk_start = line_start;
                let mut chunk_width: u16 = 0;
                let mut byte = line_start;
                for grapheme in part.graphemes(true) {
                    let gw = grapheme.width() as u16;
                    if chunk_width + gw > width && chunk_width > 0 {
                        rows.push(VisualRow {
                            start: chunk_start,
                            end: byte,
                        });
                        chunk_start = byte;
                        chunk_width = 0;
                    }
                    byte += grapheme.len();
                    chunk_width = chunk_width.saturating_add(gw);
                }
                rows.push(VisualRow {
                    start: chunk_start,
                    end: byte,
                });
            }
            line_start = line_end + 1;
        }
        if rows.is_empty() {
            rows.push(VisualRow { start: 0, end: 0 });
        }
        rows
    }

    fn cursor_visual_index(&self, width: u16) -> usize {
        let rows = self.visual_rows(width);
        self.cursor_visual_index_for_rows(&rows)
    }

    fn cursor_visual_index_for_rows(&self, rows: &[VisualRow]) -> usize {
        if rows.is_empty() {
            return 0;
        }
        for (idx, row) in rows.iter().enumerate() {
            if self.cursor < row.start {
                return idx;
            }
            if self.cursor < row.end {
                return idx;
            }
            if self.cursor == row.end {
                let is_last = match rows.get(idx + 1) {
                    None => true,
                    Some(next) => next.start != row.end,
                };
                if is_last {
                    return idx;
                }
                continue;
            }
        }
        rows.len() - 1
    }

    fn byte_for_column(buf: &str, row: &VisualRow, goal: u16) -> usize {
        let mut width: u16 = 0;
        let mut byte = row.start;
        let end = row.end.min(buf.len());
        let start = row.start.min(buf.len());
        if start >= end {
            return start;
        }
        for grapheme in buf[start..end].graphemes(true) {
            let gw = grapheme.width() as u16;
            if width + gw > goal {
                break;
            }
            byte += grapheme.len();
            width = width.saturating_add(gw);
        }
        byte
    }

    /// Visual cursor position `(col, row)` for `width`.
    pub fn cursor_visual_pos(&self, width: u16) -> (u16, u16) {
        let rows = self.visual_rows(width);
        let idx = self.cursor_visual_index_for_rows(&rows);
        let row = &rows[idx.min(rows.len().saturating_sub(1))];
        let start = row.start.min(self.buf.len());
        let cursor = self.cursor.min(self.buf.len());
        let col = if cursor >= start && cursor <= row.end.min(self.buf.len()) {
            self.buf[start..cursor].width() as u16
        } else {
            0
        };
        (col, idx as u16)
    }

    /// Wrapped row texts for `width`, one entry per visual row.
    pub fn visual_text_rows(&self, width: u16) -> Vec<String> {
        self.visual_rows(width)
            .iter()
            .map(|row| {
                let end = row.end.min(self.buf.len());
                let begin = row.start.min(end);
                self.buf[begin..end].to_string()
            })
            .collect()
    }

    /// Re-match the open search for the buffer as it now stands: newest lit,
    /// buffer kept as the query.
    fn rematch_search(&mut self, search: &mut ReverseSearch) {
        search.matches = history_search_matches(&self.history, &self.buf);
        search.sel = 0;
        self.cursor = self.buf.len();
        self.scroll_x.set(0);
        self.prefer_col = None;
    }

    /// All mention intervals in the current buffer, as byte ranges.
    pub fn mention_ranges(&self) -> Vec<(Range<usize>, MentionKind)> {
        parse_mentions(&self.buf)
            .into_iter()
            .map(|m| (m.range, m.kind))
            .collect()
    }

    /// Parsed mentions in the current buffer.
    pub fn mentions(&self) -> Vec<Mention> {
        parse_mentions(&self.buf)
    }

    /// Pre-send hint when the buffer carries more references than one turn
    /// resolves. Pure and non-blocking; the server stays authoritative.
    pub fn mention_hint(&self) -> Option<String> {
        wf_common::mention::mention_turn_hint(&self.buf)
    }

    /// All staged attachment placeholders in the buffer.
    pub fn attachment_spans(&self) -> Vec<AttachmentSpan> {
        parse_attachments(&self.buf)
    }

    /// Semantic unit ending at or containing `cursor`: a mention or a
    /// staged placeholder. Backspace removes the whole unit so a
    /// reference never lingers half deleted.
    fn semantic_range_ending_at(&self, cursor: usize) -> Option<Range<usize>> {
        for m in parse_mentions(&self.buf) {
            if cursor > m.range.start && cursor <= m.range.end {
                return Some(m.range);
            }
            if cursor == m.range.end + 1 && self.buf[m.range.end..].starts_with(' ') {
                return Some(m.range);
            }
        }
        for span in parse_attachments(&self.buf) {
            if cursor > span.range.start && cursor <= span.range.end {
                return Some(span.range);
            }
            if cursor == span.range.end + 1 && self.buf[span.range.end..].starts_with(' ') {
                return Some(span.range);
            }
        }
        None
    }

    /// Semantic unit starting at or containing `cursor` for forward delete.
    fn semantic_range_starting_at(&self, cursor: usize) -> Option<Range<usize>> {
        for m in parse_mentions(&self.buf) {
            if cursor >= m.range.start && cursor < m.range.end {
                return Some(m.range);
            }
        }
        for span in parse_attachments(&self.buf) {
            if cursor >= span.range.start && cursor < span.range.end {
                return Some(span.range);
            }
        }
        None
    }

    /// Text for semantic copy at `byte`: the whole mention including the
    /// leading `@`, or the whole staged placeholder label. Plain positions
    /// fall back to a whitespace delimited word so double-click keeps its
    /// historic behavior outside references.
    /// Semantic range (mention, attachment, or word) at a byte offset.
    pub fn semantic_range_at(&self, byte: usize) -> Option<Range<usize>> {
        let byte = byte.min(self.buf.len());
        for m in parse_mentions(&self.buf) {
            if byte >= m.range.start && byte < m.range.end {
                return Some(m.range);
            }
        }
        for span in parse_attachments(&self.buf) {
            if byte >= span.range.start && byte < span.range.end {
                return Some(span.range);
            }
        }
        let (start, end) = word_bounds_around(&self.buf, byte);
        (start < end).then_some(start..end)
    }

    pub fn semantic_text_at(&self, byte: usize) -> Option<String> {
        let byte = byte.min(self.buf.len());
        for m in parse_mentions(&self.buf) {
            if byte >= m.range.start && byte < m.range.end {
                return Some(self.buf[m.range].to_string());
            }
        }
        for span in parse_attachments(&self.buf) {
            if byte >= span.range.start && byte < span.range.end {
                return Some(self.buf[span.range].to_string());
            }
        }
        let (start, end) = word_bounds_around(&self.buf, byte);
        if start < end {
            return Some(self.buf[start..end].to_string());
        }
        None
    }

    /// Insert a staged placeholder label at the cursor with a trailing
    /// space, mirroring the mention completion spacing.
    pub fn insert_attachment_label(&mut self, label: &str) {
        if self.search.is_some() {
            return;
        }
        self.leave_browsing();
        self.suppressed = false;
        self.prefer_col = None;
        let insert = if label.ends_with(' ') {
            label.to_string()
        } else {
            format!("{label} ")
        };
        self.buf.insert_str(self.cursor, &insert);
        self.cursor += insert.len();
    }

    /// Remove a malformed placeholder fragment beginning at `prefix` (an
    /// unclosed label left behind by external edits), bounded to its closing
    /// bracket or a short window so unrelated text is never swept away.
    pub fn remove_dangling_prefix(&mut self, prefix: &str) -> bool {
        let Some(pos) = self.buf.find(prefix) else {
            return false;
        };
        let after = pos + prefix.len();
        let end = if let Some(offset) = self.buf[after..].find(']') {
            after + offset + 1
        } else if let Some(offset) = self.buf[after..].find('\n') {
            after + offset
        } else {
            let mut bound = (after + 128).min(self.buf.len());
            while bound > after && !self.buf.is_char_boundary(bound) {
                bound -= 1;
            }
            bound
        };
        let mut end = end;
        if self.buf[end..].starts_with(' ') {
            end += 1;
        }
        self.buf.drain(pos..end);
        if self.cursor > end {
            self.cursor -= end - pos;
        } else if self.cursor > pos {
            self.cursor = pos;
        }
        self.anchor = None;
        self.scroll_x.set(0);
        self.prefer_col = None;
        true
    }

    /// Remove every occurrence of `labels` from the buffer, collapsing a
    /// following space when present so clearing a stage leaves no gaps.
    pub fn remove_attachment_labels(&mut self, labels: &[String]) {
        if labels.is_empty() || self.buf.is_empty() {
            return;
        }
        for label in labels {
            while let Some(pos) = self.buf.find(label.as_str()) {
                let mut end = pos + label.len();
                if self.buf[end..].starts_with(' ') {
                    end += 1;
                }
                self.buf.drain(pos..end);
                if self.cursor > pos {
                    self.cursor = self.cursor.saturating_sub(end - pos).max(pos);
                }
            }
        }
        self.cursor = self.cursor.min(self.buf.len());
        self.scroll_x.set(0);
        self.prefer_col = None;
    }

    /// Query for the mention under the cursor, if any (text after `@` up to
    /// cursor). Used to drive the `@` filter popup.
    pub fn mention_query(&self) -> Option<String> {
        crate::mention::mention_query_at_cursor(&self.buf, self.cursor)
    }

    /// Replace the mention query at the cursor with `candidate` (inserted as
    /// `@candidate ` with a trailing space).
    pub fn apply_mention_completion(&mut self, candidate: &str) {
        if self.mention_query().is_none() {
            return;
        }
        let cursor = self.cursor;
        let at_pos = self.buf[..cursor].rfind('@').unwrap_or(cursor);
        let insert = format!("@{candidate} ");
        self.buf.replace_range(at_pos..cursor, &insert);
        self.cursor = at_pos + insert.len();
        self.scroll_x.set(0);
        self.prefer_col = None;
    }

    /// Render wrapped rows into `area`, keeping the cursor row visible.
    /// Mentions render reversed, staged placeholders render bold, and
    /// the ghost suffix only shows on the last row at the buffer end.
    pub fn render(&self, area: Rect, buf: &mut Buffer, style: Style) {
        self.render_with_file_check(area, buf, style, &|_| true);
    }

    /// Render with a file existence probe. File-like mentions missing on
    /// disk render dimmed so successful references read highlighted.
    /// Attachment placeholders always render bold and never dim.
    pub fn render_with_file_check(
        &self,
        area: Rect,
        buf: &mut Buffer,
        style: Style,
        file_exists: &dyn Fn(&str) -> bool,
    ) {
        let width = area.width.max(1);
        for row in 0..area.height {
            buf.set_string(
                area.x,
                area.y + row,
                " ".repeat(width.into()),
                Style::default(),
            );
        }
        if area.height == 0 {
            return;
        }
        if self.buf.is_empty() {
            let ph = truncate_graphemes(self.placeholder, width);
            buf.set_string(area.x, area.y, &ph, style.add_modifier(Modifier::DIM));
            return;
        }
        let rows = self.visual_rows(width);
        let cursor_idx = self.cursor_visual_index_for_rows(&rows);
        let hint = self.mention_hint();
        let hint_rows = usize::from(hint.is_some());
        let visible = usize::from(area.height);
        let body_visible = visible.saturating_sub(hint_rows);
        let start = if rows.len() <= body_visible {
            0
        } else {
            (cursor_idx + 1)
                .saturating_sub(body_visible)
                .min(rows.len() - body_visible)
        };
        let selection = self.selection_range();
        let mention_ranges = self.mention_ranges();
        let attachment_spans = self.attachment_spans();
        let ghost = self.ghost_for_render();
        for (slot, row) in rows.iter().skip(start).take(body_visible).enumerate() {
            let y = area.y + slot as u16;
            let mut col: u16 = 0;
            let end = row.end.min(self.buf.len());
            let begin = row.start.min(end);
            let mut byte_offset = begin;
            let mut active: Option<(MentionKind, Style)> = None;
            for grapheme in self.buf[begin..end].graphemes(true) {
                let w = grapheme.width() as u16;
                if col + w > width {
                    break;
                }
                if let Some(span) = attachment_spans
                    .iter()
                    .find(|s| byte_offset >= s.range.start && byte_offset < s.range.end)
                {
                    let mut g_style = style.patch(attachment_style(span.kind));
                    if selection
                        .as_ref()
                        .is_some_and(|range| byte_offset >= range.start && byte_offset < range.end)
                    {
                        g_style = g_style.add_modifier(Modifier::REVERSED);
                    }
                    buf.set_string(area.x + col, y, grapheme, g_style);
                    col += w;
                    byte_offset += grapheme.len();
                    active = None;
                    continue;
                }
                let mention_kind = mention_ranges
                    .iter()
                    .find(|(r, _)| byte_offset >= r.start && byte_offset < r.end)
                    .map(|(_, kind)| kind);
                let g_style = match mention_kind {
                    Some(kind) => {
                        let valid = match mention_file_path(kind) {
                            Some(path) => file_exists(path),
                            None => true,
                        };
                        let mention_fg = match &active {
                            Some((current, cached)) if current == kind => *cached,
                            _ => {
                                let computed = mention_style_checked(kind, valid);
                                active = Some((kind.clone(), computed));
                                computed
                            }
                        };
                        if valid {
                            style.patch(mention_fg).add_modifier(Modifier::REVERSED)
                        } else {
                            style.patch(mention_fg)
                        }
                    }
                    None => {
                        active = None;
                        style
                    }
                };
                let g_style = if selection
                    .as_ref()
                    .is_some_and(|range| byte_offset >= range.start && byte_offset < range.end)
                {
                    g_style.add_modifier(Modifier::REVERSED)
                } else {
                    g_style
                };
                buf.set_string(area.x + col, y, grapheme, g_style);
                col += w;
                byte_offset += grapheme.len();
            }
            let is_last_visible = start + slot + 1 >= rows.len();
            if is_last_visible {
                if let Some(ref suffix) = ghost {
                    let dim = style.add_modifier(Modifier::DIM);
                    for grapheme in suffix.graphemes(true) {
                        let w = grapheme.width() as u16;
                        if col + w > width {
                            break;
                        }
                        buf.set_string(area.x + col, y, grapheme, dim);
                        col += w;
                    }
                }
            }
        }
        if let Some(ref hint) = hint {
            if body_visible < visible {
                let y = area.y + body_visible as u16;
                let dim = style.add_modifier(Modifier::DIM);
                let mut col: u16 = 0;
                for grapheme in hint.graphemes(true) {
                    let w = grapheme.width() as u16;
                    if col + w > width {
                        break;
                    }
                    buf.set_string(area.x + col, y, grapheme, dim);
                    col += w;
                }
            }
        }
    }

    fn ghost_for_render(&self) -> Option<String> {
        if !self.is_at_end() {
            return None;
        }
        self.ghost()
            .map(|suffix| suffix.split('\n').next().unwrap_or("").to_string())
            .filter(|line| !line.is_empty())
    }

    /// Grapheme immediately before the cursor: `(byte_len, display_width)`.
    fn grapheme_before(&self) -> Option<(usize, usize)> {
        self.buf[..self.cursor]
            .graphemes(true)
            .next_back()
            .map(|g| (g.len(), g.width()))
    }

    /// Grapheme immediately after the cursor: `(byte_len, display_width)`.
    fn grapheme_after(&self) -> Option<(usize, usize)> {
        self.buf[self.cursor..]
            .graphemes(true)
            .next()
            .map(|g| (g.len(), g.width()))
    }

    /// Keep the cursor visible: adjust `scroll_x` so the cursor column falls
    /// inside `[scroll_x, scroll_x + width)`.
    fn update_scroll(&self, width: u16) {
        if width == 0 {
            return;
        }
        let cursor_col = self.buf[..self.cursor].width() as u16;
        let right_edge = self.scroll_x.get().saturating_add(width);
        if cursor_col >= right_edge {
            self.scroll_x
                .set(cursor_col.saturating_add(1).saturating_sub(width));
        } else if cursor_col < self.scroll_x.get() {
            self.scroll_x.set(cursor_col);
        }
    }

    /// Snap an arbitrary byte offset to the nearest grapheme boundary at or
    /// below it, clamped into the buffer.
    fn snap_to_boundary(&self, byte: usize) -> usize {
        let clamped = byte.min(self.buf.len());
        if self.buf.is_char_boundary(clamped) {
            return clamped;
        }
        let mut at = clamped;
        while at > 0 && !self.buf.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    /// Set the cursor to a byte offset, snapped to a grapheme boundary.
    /// Returns whether the cursor moved.
    pub fn set_cursor(&mut self, byte: usize) -> bool {
        self.anchor = None;
        let snapped = self.snap_outside_placeholders(self.snap_to_boundary(byte));
        if snapped == self.cursor {
            return false;
        }
        self.cursor = snapped;
        self.scroll_x.set(0);
        self.prefer_col = None;
        true
    }

    /// Byte offset for a click cell inside the input `area` drawn by the
    /// session `draw_input` path (two-column `"> "` / `"  "` prefix, same
    /// visible-window start math). Returns `None` outside the area, in the
    /// prefix gutter, or when the target visual row does not exist.
    pub fn byte_at_input_cell(&self, area: Rect, col: u16, row: u16) -> Option<usize> {
        if area.width <= 2 || area.height == 0 {
            return None;
        }
        if col < area.x || col >= area.x.saturating_add(area.width) {
            return None;
        }
        if row < area.y || row >= area.y.saturating_add(area.height) {
            return None;
        }
        let available = area.width.saturating_sub(2).max(1);
        let rows = self.visual_rows(available);
        if rows.is_empty() {
            return None;
        }
        let cursor_idx = self.cursor_visual_index_for_rows(&rows);
        let visible = usize::from(area.height);
        let start = if rows.len() <= visible {
            0
        } else {
            (cursor_idx + 1)
                .saturating_sub(visible)
                .min(rows.len() - visible)
        };
        let slot = usize::from(row.saturating_sub(area.y));
        let idx = start.saturating_add(slot);
        let target = rows.get(idx)?;
        let text_col = col.saturating_sub(area.x).saturating_sub(2);
        Some(Self::byte_for_column(&self.buf, target, text_col))
    }

    /// Visual row text plus the in-row display column for a click cell.
    /// Used for word extraction on double-click.
    pub fn visual_text_at_input_cell(
        &self,
        area: Rect,
        col: u16,
        row: u16,
    ) -> Option<(String, usize)> {
        if area.width <= 2 || area.height == 0 {
            return None;
        }
        if col < area.x || col >= area.x.saturating_add(area.width) {
            return None;
        }
        if row < area.y || row >= area.y.saturating_add(area.height) {
            return None;
        }
        let available = area.width.saturating_sub(2).max(1);
        let texts = self.visual_text_rows(available);
        if texts.is_empty() {
            return None;
        }
        let rows = self.visual_rows(available);
        let cursor_idx = self.cursor_visual_index_for_rows(&rows);
        let visible = usize::from(area.height);
        let start = if texts.len() <= visible {
            0
        } else {
            (cursor_idx + 1)
                .saturating_sub(visible)
                .min(texts.len() - visible)
        };
        let slot = usize::from(row.saturating_sub(area.y));
        let idx = start.saturating_add(slot);
        let text = texts.get(idx)?.clone();
        let display_col = usize::from(col.saturating_sub(area.x).saturating_sub(2));
        Some((text, display_col))
    }
}

impl tui_core::renderable::Renderable for Composer {
    fn render(&self, area: ratatui::layout::Rect, buf: &mut ratatui::buffer::Buffer) {
        // Default style; callers needing a custom style should use the
        // concrete `render(area, buf, style)` method directly.
        self.render(area, buf, Style::default());
    }

    fn desired_height(&self, width: u16) -> u16 {
        self.visual_row_count(width.max(1))
            .saturating_add(usize::from(self.mention_hint().is_some())) as u16
    }

    fn cursor_pos(&self, area: ratatui::layout::Rect) -> Option<(u16, u16)> {
        let (col, row) = self.cursor_visual_pos(area.width.max(1));
        let hint_rows = usize::from(self.mention_hint().is_some());
        let visible = usize::from(area.height.max(1));
        let body_visible = visible.saturating_sub(hint_rows).max(1);
        let total = self.visual_row_count(area.width.max(1));
        let start = if total <= body_visible {
            0
        } else {
            (row as usize + 1)
                .saturating_sub(body_visible)
                .min(total - body_visible)
        };
        Some((col, (row as usize).saturating_sub(start) as u16))
    }
}

/// Push one character onto a search query held in `buf`.
fn search_query_push(buf: &mut String, cursor: &mut usize, c: char) {
    buf.push(c);
    *cursor = buf.len();
}

/// Pop one character off a search query held in `buf`.
fn search_query_pop(buf: &mut String, cursor: &mut usize) {
    buf.pop();
    *cursor = buf.len();
}

/// Byte range of the whitespace delimited word around `byte`.
fn word_bounds_around(text: &str, byte: usize) -> (usize, usize) {
    let byte = byte.min(text.len());
    let bytes = text.as_bytes();
    let is_space = |b: u8| b == b' ' || b == b'\t' || b == b'\n' || b == b'\r';
    if byte < text.len() && is_space(bytes[byte]) {
        return (byte, byte);
    }
    let mut start = byte;
    while start > 0 {
        let prev = start - 1;
        if !text.is_char_boundary(prev) {
            start -= 1;
            continue;
        }
        if is_space(bytes[prev]) {
            break;
        }
        start = prev;
    }
    let mut end = byte;
    while end < text.len() {
        if is_space(bytes[end]) {
            break;
        }
        let next = end + 1;
        if next < text.len() && !text.is_char_boundary(next) {
            end += 1;
            continue;
        }
        end = next;
        if end < text.len() && !text.is_char_boundary(end) {
            continue;
        }
    }
    (start, end)
}

/// Byte offset where the previous word starts, treating `@mention` and
/// staged placeholders as atomic units.
fn word_start_before(text: &str, cursor: usize) -> usize {
    let cursor = cursor.min(text.len());
    let bytes = text.as_bytes();
    let mut pos = cursor;
    while pos > 0 && (bytes[pos - 1] == b' ' || bytes[pos - 1] == b'\t' || bytes[pos - 1] == b'\n')
    {
        pos -= 1;
    }
    if pos == 0 {
        return 0;
    }
    for m in parse_mentions(text) {
        if m.range.end == pos || (m.range.start < pos && pos <= m.range.end) {
            return m.range.start;
        }
    }
    for span in parse_attachments(text) {
        if span.range.end == pos || (span.range.start < pos && pos <= span.range.end) {
            return span.range.start;
        }
    }
    let mut start = pos;
    while start > 0 {
        let prev = start - 1;
        if !text.is_char_boundary(prev) {
            start = prev;
            continue;
        }
        if bytes[prev] == b' ' || bytes[prev] == b'\t' || bytes[prev] == b'\n' {
            break;
        }
        start = prev;
    }
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    start
}

/// Byte offset where the next word ends.
fn word_end_after(text: &str, cursor: usize) -> usize {
    let cursor = cursor.min(text.len());
    let bytes = text.as_bytes();
    let mut pos = cursor;
    while pos < text.len() && (bytes[pos] == b' ' || bytes[pos] == b'\t' || bytes[pos] == b'\n') {
        pos += 1;
    }
    for m in parse_mentions(text) {
        if m.range.start == pos || (m.range.start <= pos && pos < m.range.end) {
            return m.range.end;
        }
    }
    for span in parse_attachments(text) {
        if span.range.start == pos || (span.range.start <= pos && pos < span.range.end) {
            return span.range.end;
        }
    }
    let mut end = pos;
    while end < text.len() && bytes[end] != b' ' && bytes[end] != b'\t' && bytes[end] != b'\n' {
        end += 1;
        while end < text.len() && !text.is_char_boundary(end) {
            end += 1;
        }
    }
    end
}

/// Truncate `text` to at most `width` columns on grapheme boundaries.
fn truncate_graphemes(text: &str, width: u16) -> String {
    let mut out = String::new();
    let mut w = 0u16;
    for g in text.graphemes(true) {
        let gw = g.width() as u16;
        if w + gw > width {
            break;
        }
        out.push_str(g);
        w += gw;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_cell_maps_to_cursor_byte() {
        let mut c = Composer::new();
        c.set_text("hello");
        let area = Rect::new(0, 0, 40, 3);
        assert_eq!(c.byte_at_input_cell(area, 2, 0), Some(0));
        assert_eq!(c.byte_at_input_cell(area, 7, 0), Some(5));
        assert_eq!(c.byte_at_input_cell(area, 0, 0), Some(0));
        assert_eq!(c.byte_at_input_cell(area, 50, 0), None);
        assert_eq!(c.byte_at_input_cell(area, 5, 9), None);
        assert!(c.set_cursor(2));
        assert!(!c.set_cursor(2));
        assert_eq!(c.byte_at_input_cell(area, 4, 0), Some(2));
        let narrow = Rect::new(0, 0, 2, 3);
        assert_eq!(c.byte_at_input_cell(narrow, 0, 0), None);
    }

    #[test]
    fn inserts_characters_at_the_cursor() {
        let mut c = Composer::new();
        c.insert_char('h');
        c.insert_char('i');
        c.move_left();
        c.insert_char('e');
        assert_eq!(c.content(), "hei");
        assert_eq!(c.cursor, 2);
    }

    #[test]
    fn backspace_removes_the_previous_grapheme() {
        let mut c = Composer::new();
        c.set_text("ab");
        c.end();
        c.backspace();
        assert_eq!(c.content(), "a");
        c.home();
        c.backspace();
        assert_eq!(c.content(), "a");
    }

    #[test]
    fn delete_forward_removes_at_the_cursor() {
        let mut c = Composer::new();
        c.set_text("abc");
        c.home();
        c.delete_forward();
        assert_eq!(c.content(), "bc");
    }

    #[test]
    fn movement_is_grapheme_aware_for_wide_glyphs() {
        let mut c = Composer::new();
        c.set_text("你好");
        // "你" is two columns wide; a single left step lands on it whole.
        c.end();
        assert_eq!(c.cursor, "你好".len());
        c.move_left();
        assert_eq!(c.cursor, "你".len());
        c.move_left();
        assert_eq!(c.cursor, 0);
        c.move_left(); // clamped at the start
        assert_eq!(c.cursor, 0);
    }

    #[test]
    fn home_and_end_jump_to_the_edges() {
        let mut c = Composer::new();
        c.set_text("hello world");
        c.home();
        assert_eq!(c.cursor, 0);
        c.end();
        assert_eq!(c.cursor, "hello world".len());
    }

    #[test]
    fn history_recall_is_linear_and_restores_the_stash() {
        let mut c = Composer::new();
        c.set_text("first");
        assert_eq!(c.submit(), Some("first".to_string()));
        c.set_text("second");
        assert_eq!(c.submit(), Some("second".to_string()));
        assert_eq!(c.history_len(), 2);

        // Fresh draft; Up stashes it and shows the newest entry at the start.
        c.set_text("draft");
        c.history_prev();
        assert_eq!(c.content(), "second");
        assert!(c.browsing());
        assert!(c.is_at_start());
        c.history_prev();
        assert_eq!(c.content(), "first");
        assert!(c.is_at_start());
        // At the oldest entry Up stops (linear, never wraps).
        c.history_prev();
        assert_eq!(c.content(), "first");
        // Down moves forward with the cursor at the end, then out to draft.
        c.history_next();
        assert_eq!(c.content(), "second");
        assert!(c.is_at_end());
        c.history_next();
        assert_eq!(c.content(), "draft");
        assert!(!c.browsing());
        // Past the draft Down is a no-op.
        c.history_next();
        assert_eq!(c.content(), "draft");
    }

    #[test]
    fn history_remove_drops_by_one_based_number() {
        let mut c = Composer::new();
        assert_eq!(c.remove_number(1), None);
        assert_eq!(c.remove_number(0), None);
        for entry in ["first", "second", "third"] {
            c.set_text(entry);
            assert!(c.submit().is_some());
        }
        assert_eq!(c.remove_number(5), None);
        assert_eq!(c.remove_number(2), Some("second".to_string()));
        assert_eq!(c.history_entries(), vec!["first", "third"]);
    }

    #[test]
    fn history_clear_empties_the_list() {
        let mut c = Composer::new();
        c.set_text("first");
        assert!(c.submit().is_some());
        c.clear_history();
        assert_eq!(c.history_len(), 0);
        c.history_prev();
        assert!(!c.browsing());
    }

    #[test]
    fn history_discard_drops_only_its_own_newest_command() {
        let mut c = Composer::new();
        c.set_text("keep");
        assert!(c.submit().is_some());
        assert!(!c.discard_newest_if("/history rm 1"));
        assert_eq!(c.history_len(), 1);
        c.set_text("/history rm 1");
        assert!(c.submit().is_some());
        assert!(c.discard_newest_if("/history rm 1"));
        assert_eq!(c.history_entries(), vec!["keep"]);
    }

    #[test]
    fn history_forget_pointed_continues_browsing() {
        let mut c = Composer::new();
        for entry in ["first", "second", "third"] {
            c.set_text(entry);
            assert!(c.submit().is_some());
        }
        c.set_text("draft");
        c.history_prev();
        assert_eq!(c.content(), "third");
        assert_eq!(c.forget_pointed(), Some((3, "third".to_string())));
        // The next older entry slid into place and stays browsable.
        assert!(c.browsing());
        assert_eq!(c.content(), "second");
        assert_eq!(c.forget_pointed(), Some((2, "second".to_string())));
        assert_eq!(c.content(), "first");
        assert_eq!(c.forget_pointed(), Some((1, "first".to_string())));
        // Nothing left: falls back to the stashed draft.
        assert!(!c.browsing());
        assert_eq!(c.content(), "draft");
        assert_eq!(c.forget_pointed(), None);
    }

    #[test]
    fn history_forget_pointed_removes_the_lit_search_match() {
        let mut c = Composer::new();
        for entry in ["cargo test", "cargo typo", "make check"] {
            c.set_text(entry);
            assert!(c.submit().is_some());
        }
        c.set_text("");
        c.begin_search();
        c.search_push_text("cargo");
        assert_eq!(c.search_match_count(), 2);
        assert_eq!(c.forget_pointed(), Some((2, "cargo typo".to_string())));
        assert_eq!(c.search_match_count(), 1);
        assert_eq!(c.search_selected_text(), Some("cargo test".to_string()));
        assert_eq!(c.history_entries(), vec!["cargo test", "make check"]);
    }

    #[test]
    fn visual_rows_count_newlines_and_wraps() {
        let mut c = Composer::new();
        c.set_text("ab\ncd");
        assert_eq!(c.visual_row_count(80), 2);
        c.set_text("abcd");
        assert_eq!(c.visual_row_count(2), 2);
        assert_eq!(c.visual_row_count(80), 1);
        c.set_text("");
        assert_eq!(c.visual_row_count(80), 1);
    }

    #[test]
    fn vertical_moves_keep_column_across_short_rows() {
        let mut c = Composer::new();
        c.set_text("12345\n12\n12345");
        c.home();
        for _ in 0..4 {
            c.move_right();
        }
        assert!(c.move_down(80));
        assert_eq!(c.content()[..c.cursor].lines().last().unwrap_or(""), "12");
        assert!(c.move_down(80));
        assert!(c.move_up(80));
        assert!(c.move_up(80));
        assert!(!c.move_up(80));
        assert!(c.is_on_first_visual_row(80));
    }

    #[test]
    fn single_row_has_no_vertical_move() {
        let mut c = Composer::new();
        c.set_text("hello");
        assert_eq!(c.visual_row_count(80), 1);
        assert!(!c.move_up(80));
        assert!(!c.move_down(80));
        assert!(c.is_on_first_visual_row(80));
        assert!(c.is_on_last_visual_row(80));
    }

    #[test]
    fn ghost_prefers_the_newest_prefix_match() {
        let mut history = VecDeque::new();
        history.push_back("git status".to_string());
        history.push_back("cargo test".to_string());
        history.push_back("cargo nextest run".to_string());
        assert_eq!(
            history_ghost("cargo ", &history),
            Some("nextest run".to_string())
        );
        assert_eq!(history_ghost("git ", &history), Some("status".to_string()));
    }

    #[test]
    fn ghost_stays_empty_for_edge_inputs() {
        let mut history = VecDeque::new();
        history.push_back("git status".to_string());
        assert_eq!(history_ghost("", &history), None);
        assert_eq!(history_ghost("git status", &history), None);
        assert_eq!(history_ghost("make", &history), None);
    }

    #[test]
    fn ghost_hides_while_browsing_searching_or_suppressed() {
        let mut c = Composer::new();
        c.set_text("git status");
        assert_eq!(c.submit(), Some("git status".to_string()));
        c.set_text("git ");
        assert_eq!(c.ghost(), Some("status".to_string()));
        // Browsing shows an entry already: no ghost.
        c.history_prev();
        assert_eq!(c.content(), "git status");
        assert_eq!(c.ghost(), None);
        c.history_next();
        // Deleting holds the ghost back until typing resumes.
        c.set_text("git st");
        c.backspace();
        assert_eq!(c.content(), "git s");
        assert_eq!(c.ghost(), None);
        c.insert_char('t');
        assert_eq!(c.ghost(), Some("atus".to_string()));
        // Searching shows the query, never a ghost.
        c.begin_search();
        assert_eq!(c.ghost(), None);
        c.search_cancel();
    }

    #[test]
    fn ghost_accepts_only_at_the_end_of_line() {
        let mut c = Composer::new();
        c.set_text("git status");
        assert_eq!(c.submit(), Some("git status".to_string()));
        c.set_text("git ");
        assert!(c.is_at_end());
        assert!(c.accept_ghost());
        assert_eq!(c.content(), "git status");
        // Mid-line Right must move, not accept.
        c.set_text("git ");
        c.move_left();
        assert!(!c.is_at_end());
        assert!(!c.accept_ghost());
        assert_eq!(c.content(), "git ");
    }

    #[test]
    fn typing_leaves_browsing_and_drops_the_draft() {
        let mut c = Composer::new();
        c.set_text("first");
        c.submit();
        c.set_text("second");
        c.submit();
        c.set_text("draft");
        c.history_prev();
        assert_eq!(c.content(), "second");
        assert!(c.is_at_start());
        c.insert_char('!');
        assert!(!c.browsing());
        assert_eq!(c.content(), "!second");
        // The old draft is gone: recall starts from the edited line.
        c.history_prev();
        assert_eq!(c.content(), "second");
    }

    #[test]
    fn reverse_search_matches_newest_first_and_accepts_without_sending() {
        let mut c = Composer::new();
        for entry in ["cargo build", "git status", "cargo fmt --all"] {
            c.set_text(entry);
            c.submit();
        }
        c.set_text("half a thought");
        c.begin_search();
        assert!(c.search_active());
        assert_eq!(c.content(), "");
        c.search_push_text("cargo");
        assert_eq!(c.search_match_count(), 2);
        assert_eq!(
            c.search_selected_text(),
            Some("cargo fmt --all".to_string())
        );
        c.search_older();
        assert_eq!(c.search_selected_text(), Some("cargo build".to_string()));
        // Older stays at the oldest; newer walks back.
        c.search_older();
        assert_eq!(c.search_selected_text(), Some("cargo build".to_string()));
        c.search_newer();
        assert_eq!(
            c.search_selected_text(),
            Some("cargo fmt --all".to_string())
        );
        // Enter (accept) closes without submitting.
        assert!(c.search_accept());
        assert!(!c.search_active());
        assert_eq!(c.content(), "cargo fmt --all");
    }

    #[test]
    fn reverse_search_cancel_restores_the_draft() {
        let mut c = Composer::new();
        c.set_text("git status");
        c.submit();
        c.set_text("half a thought");
        c.begin_search();
        c.search_push_text("git");
        c.search_cancel();
        assert!(!c.search_active());
        assert_eq!(c.content(), "half a thought");
    }

    #[test]
    fn seeding_prepends_without_duplicates_and_shifts_browsing() {
        let mut c = Composer::new();
        c.set_text("mine one");
        c.submit();
        c.set_text("mine two");
        c.submit();
        c.set_text("draft");
        c.history_prev();
        assert_eq!(c.content(), "mine two");
        assert!(c.seed_older(vec!["older one".to_string(), "mine one".to_string()]));
        assert_eq!(
            c.history_entries(),
            vec![
                "older one".to_string(),
                "mine one".to_string(),
                "mine two".to_string()
            ]
        );
        assert_eq!(c.content(), "mine two");
        assert!(!c.seed_older(vec!["mine two".to_string()]));
    }

    #[test]
    fn clear_all_archives_the_draft_and_empties_the_buffer() {
        let mut c = Composer::new();
        c.set_text("precious draft");
        c.clear_all();
        assert_eq!(c.content(), "");
        assert_eq!(c.history_entries(), vec!["precious draft".to_string()]);

        // A second clear-all with fresh text recalls the previous draft.
        c.set_text("new text");
        c.clear_all();
        assert_eq!(c.content(), "");
        assert_eq!(
            c.history_entries(),
            vec!["precious draft".to_string(), "new text".to_string()]
        );
    }

    #[test]
    fn clear_all_skips_empty_input() {
        let mut c = Composer::new();
        c.clear_all();
        assert!(c.history_entries().is_empty());
    }

    #[test]
    fn submit_records_history_dedups_and_clears() {
        let mut c = Composer::new();
        assert_eq!(c.submit(), None);
        c.set_text("hello");
        assert_eq!(c.submit(), Some("hello".to_string()));
        c.set_text("hello");
        assert_eq!(c.submit(), Some("hello".to_string()), "duplicate skipped");
        assert_eq!(c.history_len(), 1);
        assert!(c.is_empty());
    }

    #[test]
    fn history_is_bounded() {
        let mut c = Composer::new();
        for i in 0..HISTORY_LIMIT + 10 {
            c.set_text(format!("msg-{i}"));
            c.submit();
        }
        assert_eq!(c.history_len(), HISTORY_LIMIT);
        assert!(c.content().is_empty());
    }

    #[test]
    fn cursor_column_tracks_scroll_for_wide_content() {
        let mut c = Composer::new();
        c.set_text("a".repeat(80));
        c.end();
        // The area is 20 columns; the cursor sits at the far end and the
        // scroll anchors it inside the visible window.
        let col = c.cursor_col(20);
        assert!(col < 20, "cursor stays visible, got col {col}");
        c.home();
        assert_eq!(c.cursor_col(20), 0);
    }

    #[test]
    fn over_limit_mentions_render_a_hint_row() {
        let mut c = Composer::new();
        let text = (0..9)
            .map(|i| format!("@skill:s{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        c.set_text(&text);
        assert!(c.mention_hint().is_some());
        let width = 80u16;
        let height = (c.visual_row_count(width) + 1) as u16;
        let mut buf = Buffer::empty(Rect::new(0, 0, width, height));
        c.render(Rect::new(0, 0, width, height), &mut buf, Style::default());
        let bottom: String = (0..width)
            .map(|x| buf[(x, height - 1)].symbol().to_string())
            .collect();
        assert!(
            bottom.contains("mention(s) over the turn cap"),
            "hint row reads: {bottom}"
        );
    }

    #[test]
    fn selection_extends_shrinks_and_replaces_on_typing() {
        let mut c = Composer::new();
        c.set_text("hello world");
        c.select_left();
        c.select_left();
        assert_eq!(c.selected_text(), "ld");
        c.select_right();
        assert_eq!(c.selected_text(), "d");
        c.select_right();
        assert!(!c.has_selection());
        c.select_home();
        assert_eq!(c.selected_text(), "hello world");
        c.insert_char('x');
        assert_eq!(c.content(), "x");
        assert!(!c.has_selection());
    }

    #[test]
    fn kill_chords_fill_buffer_and_yank_restores() {
        let mut c = Composer::new();
        c.set_text("hello world");
        c.home();
        c.delete_to_end_of_line();
        assert_eq!(c.content(), "");
        assert!(c.has_kill());
        assert!(c.yank());
        assert_eq!(c.content(), "hello world");
        c.delete_to_start_of_line();
        assert_eq!(c.content(), "");
        assert!(c.yank());
        assert_eq!(c.content(), "hello world");
    }

    #[test]
    fn cut_selection_moves_text_to_kill_buffer() {
        let mut c = Composer::new();
        c.set_text("hello world");
        c.select_range(6, 11);
        assert_eq!(c.cut_selection().as_deref(), Some("world"));
        assert_eq!(c.content(), "hello ");
        assert!(c.yank());
        assert_eq!(c.content(), "hello world");
    }

    #[test]
    fn pasted_placeholder_backspace_removes_the_whole_label() {
        let label = "[Pasted 1 ~3 lines | hello… …world]";
        let mut c = Composer::new();
        c.set_text(&format!("{label} tail"));
        c.set_cursor(label.len());
        c.backspace();
        assert_eq!(c.content(), "tail");
        assert_eq!(c.cursor(), 0);
    }

    #[test]
    fn pasted_placeholder_is_skipped_by_cursor_movement() {
        let label = "[Pasted 1 ~3 lines | hello… …world]";
        let mut c = Composer::new();
        c.set_text(&format!("{label} tail"));
        c.home();
        c.move_right();
        assert_eq!(c.cursor(), label.len());
        c.move_left();
        assert_eq!(c.cursor(), 0);
        assert_eq!(c.content(), format!("{label} tail"));
    }

    #[test]
    fn selection_touching_a_pasted_placeholder_expands_to_the_whole_label() {
        let label = "[Pasted 1 ~3 lines | hello… …world]";
        let mut c = Composer::new();
        c.set_text(&format!("{label} tail"));
        c.select_range(3, 8);
        assert_eq!(c.selected_text(), label);
        assert!(c.delete_selection());
        assert_eq!(c.content(), " tail");
    }

    #[test]
    fn renders_placeholder_when_empty() {
        let c = Composer::new();
        let mut buf = Buffer::empty(Rect::new(0, 0, 10, 1));
        c.render(Rect::new(0, 0, 10, 1), &mut buf, Style::default());
        let first = buf[(0, 0)].symbol();
        assert_eq!(
            first, "T",
            "placeholder text carries no prompt mark (the outer line draws it)"
        );
        // Empty input renders no cursor offset past the placeholder text.
        assert_eq!(c.cursor_col(10), 0);
    }
}
