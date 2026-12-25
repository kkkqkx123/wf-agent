//! Mouse hit testing for the interactive session.
//!
//! Pure geometry for the jump badge and later content hits. Rendering owns
//! the text choice; this module only turns an area plus the chosen texts
//! into a hit rectangle so paint and hit stay on one formula.

use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

/// Text area for the badge: when the gutter shows the badge anchors to the
/// text area so it never covers the bar.
pub(crate) fn badge_area_for(scroll_area: Rect, scrollbar_visible: bool) -> Rect {
    if scrollbar_visible && scroll_area.width > 1 {
        Rect::new(
            scroll_area.x,
            scroll_area.y,
            scroll_area.width - 1,
            scroll_area.height,
        )
    } else {
        scroll_area
    }
}

/// Hit rectangle for the badge texts. Returns `None` when the badge does
/// not belong on screen (empty area, no text fits).
pub(crate) fn badge_rect(badge_area: Rect, full: &str, short: &str) -> Option<Rect> {
    use unicode_width::UnicodeWidthStr;
    if badge_area.width == 0 || badge_area.height == 0 {
        return None;
    }
    let text = if (full.width() as u16) < badge_area.width {
        full
    } else if (short.width() as u16) < badge_area.width {
        short
    } else {
        return None;
    };
    let text_width = text.width() as u16;
    if text_width >= badge_area.width {
        return None;
    }
    let x = badge_area.x.saturating_add(
        badge_area
            .width
            .saturating_sub(text_width)
            .saturating_sub(1),
    );
    let y = badge_area
        .y
        .saturating_add(badge_area.height.saturating_sub(1));
    Some(Rect::new(x, y, text_width, 1))
}

/// Whether a terminal cell hits the badge rectangle.
pub(crate) fn badge_contains(rect: &Rect, col: u16, row: u16) -> bool {
    row == rect.y && col >= rect.x && col < rect.x.saturating_add(rect.width)
}

/// Slice a display row text by character columns `[start, end)`.
/// Columns count characters, matching `word_at_col`.
#[cfg(test)]
pub(crate) fn slice_row_chars(text: &str, start: usize, end: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let end = end.min(chars.len());
    let start = start.min(end);
    chars[start..end].iter().collect()
}

/// Whether a terminal cell hits the composer input area (the bottom prompt
/// viewport). The two-column `"> "` prefix counts as inside: clicks there
/// land at the row start.
pub(crate) fn composer_contains(input_area: &Rect, col: u16, row: u16) -> bool {
    input_area.width > 2
        && input_area.height > 0
        && col >= input_area.x
        && col < input_area.x.saturating_add(input_area.width)
        && row >= input_area.y
        && row < input_area.y.saturating_add(input_area.height)
}

/// Whether a press and release belong to one click: same cell and same
/// snapshot generation. Cross-generation pairs are drags, never clicks.
pub(crate) fn press_matches_release(
    press_col: u16,
    press_row: u16,
    press_gen: u64,
    release_col: u16,
    release_row: u16,
    release_gen: u64,
) -> bool {
    press_col == release_col && press_row == release_row && press_gen == release_gen
}

/// Click target inside the scrollback content area. Badge and gutter are
/// handled before this; only summary and sub-agent start rows land here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClickTarget {
    Tool { tool_call_id: String },
    Subagent { seq: u64 },
}

/// Hover affordance target for one terminal cell: the badge, one clickable
/// content row, a copy-glyph row, or nothing. Mirrors the click routing so
/// the highlight never promises an action the release path would refuse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HoverTarget {
    Badge,
    Content(ClickTarget),
    /// Row carries the copy glyph; `index` is the scrollback entry the
    /// payload resolution starts from.
    Copy {
        kind: super::copy::CopyTargetKind,
        index: usize,
    },
    None,
}

impl HoverTarget {
    /// Whether the target paints an underline.
    pub(crate) fn is_clickable(&self) -> bool {
        !matches!(self, HoverTarget::None)
    }
}

/// Whether a hover move warrants a frame: same-cell repeats never do, a
/// target flip always does, and a row move across clickable rows does so
/// the underline follows. Column moves inside one painted row and moves
/// inside non-clickable areas stay frameless.
pub(crate) fn hover_frame_needed(
    old_cell: Option<(u16, u16)>,
    old_target: &HoverTarget,
    new_col: u16,
    new_row: u16,
    new_target: &HoverTarget,
) -> bool {
    if old_cell == Some((new_col, new_row)) {
        return false;
    }
    if old_target != new_target {
        return true;
    }
    new_target.is_clickable() && old_cell.map(|(_, row)| row) != Some(new_row)
}

/// Minimum effective text width for the copy glyph: below it the row-end
/// cell stays ordinary text so narrow terminals never lose content to
/// the affordance.
pub(crate) const COPY_GLYPH_MIN_TEXT_WIDTH: u16 = 24;

/// Rectangle of the one-cell copy glyph at the end of a hovered row:
/// the last text cell of the scroll area, left of the scrollbar gutter
/// when shown. Pure overlay geometry over the published scroll area;
/// `None` when the text width is too narrow to spare the cell.
pub(crate) fn copy_glyph_rect(area: Rect, show_bar: bool, row: u16) -> Option<Rect> {
    let text_width = if show_bar {
        area.width.saturating_sub(1)
    } else {
        area.width
    };
    if text_width < COPY_GLYPH_MIN_TEXT_WIDTH {
        return None;
    }
    Some(Rect::new(area.x.saturating_add(text_width - 1), row, 1, 1))
}

/// Auto-scroll direction for a drag cell vertically outside the scroll
/// viewport: `-1` above the top edge, `+1` below the bottom edge, `None`
/// inside. The caller ticks the viewport one notch and pins the selection
/// head to the newly exposed edge row.
pub(crate) fn autoscroll_dir_for_row(row: u16, area: &Rect) -> Option<i8> {
    if area.height == 0 {
        return None;
    }
    if row < area.y {
        Some(-1)
    } else if row >= area.y.saturating_add(area.height) {
        Some(1)
    } else {
        None
    }
}

/// Word at a display column: whitespace-delimited token containing the
/// column (columns count characters, best effort for wide glyphs).
pub(crate) fn word_at_col(text: &str, col: usize) -> Option<String> {
    if text.trim().is_empty() {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0usize;
    while index < chars.len() {
        while index < chars.len() && chars[index].is_whitespace() {
            index += 1;
        }
        if index >= chars.len() {
            break;
        }
        let start = index;
        while index < chars.len() && !chars[index].is_whitespace() {
            index += 1;
        }
        let end = index;
        if col >= start && col < end {
            return Some(chars[start..end].iter().collect());
        }
    }
    None
}

/// Char index of the grapheme under a display column: widths are
/// accumulated per grapheme so wide glyphs map to their first char.
pub(crate) fn char_index_for_display_col(text: &str, col: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;
    let mut width = 0usize;
    for (index, grapheme) in text.graphemes(true).enumerate() {
        if width + grapheme.width().max(1) > col {
            return index;
        }
        width += grapheme.width().max(1);
    }
    text.chars().count()
}

use super::anchors::AnchorKind;
use super::InteractiveController;
use tui_core::panel_select::TextPos;

impl InteractiveController {
    /// Sequence number and scrollback position for a viewport-relative row.
    /// Returns `None` for streaming tail rows and outside rows. Uses the
    /// prepared scrollback row index, so no reflow runs here.
    pub(crate) fn seq_at_display_row(&self, display_row: usize) -> Option<(u64, usize)> {
        let capacity = usize::from(self.last_layout_height.max(1));
        if display_row >= capacity {
            return None;
        }
        let target = self.viewport_top_row().saturating_add(display_row);
        if target >= self.prep.total_rows() {
            return None;
        }
        let (index, _) = self.message_at_display_row(target)?;
        let seq = self.scrollback.get(index)?.seq_no();
        (seq != 0).then_some((seq, index))
    }

    /// Tool hit for a sequence number: an expandable summary row only.
    pub(crate) fn tool_hit_for_seq(&self, seq: u64) -> Option<String> {
        self.tool_blocks.iter().find_map(|(id, block)| {
            if block.summary_seq == seq && block.expandable {
                Some(id.clone())
            } else {
                None
            }
        })
    }

    /// Sub-agent hit for a sequence number: a live start row of an enabled
    /// kind only.
    pub(crate) fn sub_hit_for_seq(&self, seq: u64) -> Option<u64> {
        if self.anchor_disabled.contains(&AnchorKind::SubAgent) {
            return None;
        }
        let live = self.scrollback.iter().any(|row| row.seq_no() == seq);
        if !live {
            return None;
        }
        self.subagent_blocks
            .values()
            .find(|block| block.start_seq == seq)
            .map(|block| block.start_seq)
    }

    /// Content click target for a viewport-relative row. Sub-agent starts
    /// win over tool summaries so one row never means two actions.
    pub(crate) fn content_click_target(&self, display_row: usize) -> Option<ClickTarget> {
        let (seq, _) = self.seq_at_display_row(display_row)?;
        if let Some(seq) = self.sub_hit_for_seq(seq) {
            return Some(ClickTarget::Subagent { seq });
        }
        if let Some(tool_call_id) = self.tool_hit_for_seq(seq) {
            return Some(ClickTarget::Tool { tool_call_id });
        }
        None
    }

    /// Hover target for one absolute terminal cell. Badge first, then the
    /// content row under the cell with the same priority as clicks; the
    /// gutter column and outside cells never paint. Reads the live layout
    /// so a stationary cursor follows scrolled content.
    pub(crate) fn hover_target_at(&self, col: u16, row: u16) -> HoverTarget {
        if let Some(rect) = self.last_badge_rect {
            if badge_contains(&rect, col, row) {
                return HoverTarget::Badge;
            }
        }
        let Some(area) = self.last_scroll_area else {
            return HoverTarget::None;
        };
        if row < area.y || row >= area.y.saturating_add(area.height) {
            return HoverTarget::None;
        }
        if let Some(gutter) = self.session_gutter_rect() {
            if col < area.x || col >= gutter.x {
                return HoverTarget::None;
            }
        } else if col < area.x || col >= area.x.saturating_add(area.width) {
            return HoverTarget::None;
        }
        let display_row = row.saturating_sub(area.y) as usize;
        let show_bar = self.session_gutter_rect().is_some();
        if copy_glyph_rect(area, show_bar, row).is_some() {
            if let Some((kind, index)) = self.copy_target_at_display_row(display_row) {
                return HoverTarget::Copy { kind, index };
            }
        }
        match self.content_click_target(display_row) {
            Some(target) => HoverTarget::Content(target),
            None => HoverTarget::None,
        }
    }

    /// Copy classification for a viewport-relative row: the payload kind
    /// and its scrollback entry. Returns `None` for streaming rows,
    /// outside rows and rows with no copyable segment or tool block.
    pub(crate) fn copy_target_at_display_row(
        &self,
        display_row: usize,
    ) -> Option<(super::copy::CopyTargetKind, usize)> {
        let (_, index) = self.seq_at_display_row(display_row)?;
        let kind = self.copy_target_at_index(index)?;
        Some((kind, index))
    }

    /// Whether a terminal cell lands on the copy glyph as painted for
    /// its row. The badge keeps priority on the shared corner cell, so
    /// a glyph that would sit under the badge does not hit.
    pub(crate) fn copy_glyph_contains(&self, col: u16, row: u16) -> bool {
        let Some(area) = self.last_scroll_area else {
            return false;
        };
        if row < area.y || row >= area.y.saturating_add(area.height) {
            return false;
        }
        if let Some(badge) = self.last_badge_rect {
            if badge_contains(&badge, col, row) {
                return false;
            }
        }
        let show_bar = self.session_gutter_rect().is_some();
        let Some(rect) = copy_glyph_rect(area, show_bar, row) else {
            return false;
        };
        col == rect.x && row == rect.y
    }

    /// Handle one content click: toggle the tool block or jump to the sub
    /// start. Returns true when an action landed and a full frame is due.
    pub(crate) fn handle_content_click(&mut self, display_row: usize) -> bool {
        let Some(target) = self.content_click_target(display_row) else {
            return false;
        };
        match target {
            ClickTarget::Tool { tool_call_id } => {
                self.toggle_tool_block_to(&tool_call_id, None);
                true
            }
            ClickTarget::Subagent { seq } => {
                self.jump_to_seq(seq);
                true
            }
        }
    }

    /// Structured plain text of the logical line behind one visible
    /// display row, extracted through the same pipeline (and actor-mark
    /// stripping) as a whole-line drag selection. Returns `None` for
    /// streaming rows, outside rows, and logical lines whose extracted
    /// text is only whitespace or an actor mark.
    pub(crate) fn logical_line_text_for_display_row(&self, display_row: usize) -> Option<String> {
        let capacity = usize::from(self.last_layout_height.max(1));
        if display_row >= capacity {
            return None;
        }
        let target = self.viewport_top_row().saturating_add(display_row);
        if target >= self.prep.total_rows() {
            return None;
        }
        let (message, row_in_message) = self.message_at_display_row(target)?;
        let (_, rows) = self.logical_rows.get(message)?;
        let geometry = self.message_geometry(message)?;
        let last_row = geometry.total_rows().saturating_sub(1);
        let local = geometry.row_col_to_textpos(row_in_message.min(last_row), 0);
        let line_text = rows.get(local.line)?;
        let width = line_text.as_str().width();
        let text = geometry.extract_text(
            TextPos::new(local.line, 0),
            TextPos::new(local.line, width),
            rows,
            None,
        )?;
        let kind = self.scrollback.get(message)?.kind();
        let stripped =
            super::selection::strip_actor_prefix(&text, kind, TextPos::new(local.line, 0));
        (!stripped.trim().is_empty()).then_some(stripped)
    }

    /// Word at a viewport-relative display row and display column,
    /// located on the logical line behind the row so the result is a
    /// substring of the same plain projection a drag selection reads.
    pub(crate) fn logical_word_for_display_position(
        &self,
        display_row: usize,
        display_col: usize,
    ) -> Option<String> {
        let pos = self.transcript_pos_at_display_row(display_row, display_col)?;
        let upper = self
            .logical_offsets
            .partition_point(|base| *base <= pos.line);
        if upper == 0 {
            return None;
        }
        let message = upper - 1;
        let base = *self.logical_offsets.get(message)?;
        let (_, rows) = self.logical_rows.get(message)?;
        let text = rows.get(pos.line.saturating_sub(base))?;
        let char_col = char_index_for_display_col(text, pos.col);
        word_at_col(text, char_col)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    pub(crate) fn badge_area_reserves_gutter_when_bar_visible() {
        let area = Rect::new(0, 0, 30, 10);
        let with_bar = badge_area_for(area, true);
        assert_eq!(with_bar.width, 29);
        assert_eq!(with_bar.x + with_bar.width, area.x + area.width - 1);
        let without = badge_area_for(area, false);
        assert_eq!(without, area);
    }

    #[test]
    pub(crate) fn badge_rect_anchors_bottom_right() {
        let area = Rect::new(0, 0, 30, 10);
        let rect = badge_rect(area, "↓ 3 more · End for latest", "↓ 3 more").expect("fits");
        assert_eq!(rect.height, 1);
        assert_eq!(rect.y, 9);
        assert!(rect.x + rect.width < area.x + area.width);
    }

    #[test]
    pub(crate) fn badge_rect_hides_when_narrow() {
        let area = Rect::new(0, 0, 3, 10);
        assert!(badge_rect(area, "↓ 3 more · End for latest", "↓ 3 more").is_none());
        let empty = Rect::new(0, 0, 0, 10);
        assert!(badge_rect(empty, "full", "short").is_none());
    }

    #[test]
    pub(crate) fn badge_contains_checks_single_row_span() {
        let rect = Rect::new(10, 5, 6, 1);
        assert!(badge_contains(&rect, 10, 5));
        assert!(badge_contains(&rect, 15, 5));
        assert!(!badge_contains(&rect, 16, 5));
        assert!(!badge_contains(&rect, 9, 5));
        assert!(!badge_contains(&rect, 12, 4));
        assert!(!badge_contains(&rect, 12, 6));
    }

    #[test]
    pub(crate) fn composer_contains_checks_input_viewport() {
        let area = Rect::new(0, 20, 40, 3);
        assert!(composer_contains(&area, 0, 20));
        assert!(composer_contains(&area, 39, 22));
        assert!(!composer_contains(&area, 40, 20));
        assert!(!composer_contains(&area, 5, 19));
        assert!(!composer_contains(&area, 5, 23));
        let narrow = Rect::new(0, 20, 2, 3);
        assert!(!composer_contains(&narrow, 0, 20));
        let flat = Rect::new(0, 20, 40, 0);
        assert!(!composer_contains(&flat, 5, 20));
    }

    #[test]
    pub(crate) fn row_slicing_covers_edges_and_empty() {
        assert_eq!(slice_row_chars("hello world", 0, 5), "hello");
        assert_eq!(slice_row_chars("hello world", 6, 11), "world");
        assert_eq!(slice_row_chars("hello", 3, 99), "lo");
        assert_eq!(slice_row_chars("hello", 5, 5), "");
        assert_eq!(slice_row_chars("", 0, 3), "");
    }

    #[test]
    pub(crate) fn press_release_requires_same_cell_and_generation() {
        assert!(press_matches_release(5, 5, 7, 5, 5, 7));
        assert!(!press_matches_release(5, 5, 7, 6, 5, 7));
        assert!(!press_matches_release(5, 5, 7, 5, 6, 7));
        assert!(!press_matches_release(5, 5, 7, 5, 5, 8));
    }

    #[test]
    pub(crate) fn word_selection_picks_token_at_column() {
        assert_eq!(word_at_col("hello world", 1), Some("hello".to_string()));
        assert_eq!(word_at_col("hello world", 6), Some("world".to_string()));
        assert_eq!(word_at_col("hello world", 5), None);
        assert_eq!(word_at_col("   ", 1), None);
        assert_eq!(word_at_col("", 0), None);
    }

    #[test]
    pub(crate) fn autoscroll_direction_follows_vertical_overflow() {
        let area = Rect::new(0, 5, 40, 10);
        assert_eq!(autoscroll_dir_for_row(4, &area), Some(-1));
        assert_eq!(autoscroll_dir_for_row(5, &area), None);
        assert_eq!(autoscroll_dir_for_row(14, &area), None);
        assert_eq!(autoscroll_dir_for_row(15, &area), Some(1));
        assert_eq!(autoscroll_dir_for_row(99, &area), Some(1));
        let flat = Rect::new(0, 5, 40, 0);
        assert_eq!(autoscroll_dir_for_row(4, &flat), None);
    }

    #[test]
    pub(crate) fn hover_frame_only_on_flips_and_clickable_row_moves() {
        let plain = HoverTarget::None;
        let badge = HoverTarget::Badge;
        let tool = HoverTarget::Content(ClickTarget::Tool {
            tool_call_id: "t".to_string(),
        });
        assert!(!hover_frame_needed(Some((5, 5)), &tool, 5, 5, &tool));
        assert!(!hover_frame_needed(Some((5, 5)), &plain, 6, 5, &plain));
        assert!(!hover_frame_needed(Some((5, 5)), &plain, 6, 6, &plain));
        assert!(hover_frame_needed(None, &plain, 5, 5, &tool));
        assert!(hover_frame_needed(Some((5, 5)), &tool, 6, 5, &plain));
        assert!(hover_frame_needed(Some((5, 5)), &tool, 5, 6, &tool));
        assert!(!hover_frame_needed(Some((5, 5)), &tool, 6, 5, &tool));
        assert!(hover_frame_needed(Some((5, 5)), &tool, 6, 5, &badge));
        let copy = HoverTarget::Copy {
            kind: crate::interactive::copy::CopyTargetKind::Message,
            index: 0,
        };
        let copy_next = HoverTarget::Copy {
            kind: crate::interactive::copy::CopyTargetKind::Code,
            index: 1,
        };
        assert!(!hover_frame_needed(Some((5, 5)), &copy, 20, 5, &copy));
        assert!(hover_frame_needed(Some((5, 5)), &copy, 5, 6, &copy_next));
        assert!(hover_frame_needed(Some((5, 5)), &copy, 6, 5, &plain));
    }

    #[test]
    pub(crate) fn copy_glyph_rect_anchors_row_end_and_hides_when_narrow() {
        let area = Rect::new(0, 0, 30, 10);
        assert_eq!(
            copy_glyph_rect(area, false, 4),
            Some(Rect::new(29, 4, 1, 1))
        );
        assert_eq!(copy_glyph_rect(area, true, 4), Some(Rect::new(28, 4, 1, 1)));
        let placed = Rect::new(5, 2, 30, 10);
        assert_eq!(
            copy_glyph_rect(placed, false, 7),
            Some(Rect::new(34, 7, 1, 1))
        );
        assert!(copy_glyph_rect(Rect::new(0, 0, 24, 10), false, 0).is_some());
        assert_eq!(copy_glyph_rect(Rect::new(0, 0, 23, 10), false, 0), None);
        assert_eq!(copy_glyph_rect(Rect::new(0, 0, 24, 10), true, 0), None);
    }

    pub(crate) async fn hover_controller(rows: usize) -> InteractiveController {
        let client = wf_client::WfClient::new(wf_client::ClientConfig::new("http://127.0.0.1:1"));
        let mut ctl = InteractiveController::start(client, "exec".into()).await;
        ctl.last_layout_width = 30;
        ctl.last_layout_height = 10;
        let mut lines: Vec<crate::transcript::HistoryLine> = (0..rows)
            .map(|index| crate::transcript::HistoryLine::new(format!("row {index:03}")))
            .collect();
        for line in &mut lines {
            line.set_kind(crate::transcript::EntryKind::Assistant);
        }
        ctl.assign_seq(&mut lines);
        ctl.scrollback = lines;
        ctl.content_version = ctl.content_version.wrapping_add(1);
        let scrollback = std::mem::take(&mut ctl.scrollback);
        ctl.prep.sync_replace(&scrollback, 30, ctl.content_version);
        ctl.scrollback = scrollback;
        ctl
    }

    #[tokio::test]
    pub(crate) async fn hover_badge_wins_and_plain_rows_carry_copy() {
        let mut ctl = hover_controller(5).await;
        let area = Rect::new(0, 0, 30, 10);
        ctl.last_scroll_area = Some(area);
        ctl.last_badge_rect = Some(Rect::new(22, 9, 7, 1));
        assert_eq!(ctl.hover_target_at(23, 9), HoverTarget::Badge);
        assert!(matches!(
            ctl.hover_target_at(2, 0),
            HoverTarget::Copy {
                kind: crate::interactive::copy::CopyTargetKind::Message,
                index: 0
            }
        ));
        assert_eq!(ctl.hover_target_at(2, 40), HoverTarget::None);
    }

    #[tokio::test]
    pub(crate) async fn hover_gutter_column_never_paints() {
        let mut ctl = hover_controller(50).await;
        ctl.set_session_scrollbar(true);
        let area = Rect::new(0, 0, 30, 10);
        ctl.last_scroll_area = Some(area);
        assert!(ctl.scrollbar_currently_visible(area));
        let gutter = ctl.session_gutter_rect().expect("bar shows");
        assert_eq!(ctl.hover_target_at(gutter.x, 2), HoverTarget::None);
        assert!(matches!(
            ctl.hover_target_at(area.x, 2),
            HoverTarget::Copy { .. }
        ));
    }

    #[tokio::test]
    pub(crate) async fn hover_subagent_start_row_is_clickable() {
        let mut ctl = hover_controller(0).await;
        ctl.record_subagent_started("child", "worker", None, None);
        ctl.settle_scrollback();
        ctl.content_version = ctl.content_version.wrapping_add(1);
        let scrollback = std::mem::take(&mut ctl.scrollback);
        ctl.prep.sync_replace(&scrollback, 30, ctl.content_version);
        ctl.scrollback = scrollback;
        let area = Rect::new(0, 0, 30, 10);
        ctl.last_scroll_area = Some(area);
        let seq = ctl
            .subagent_blocks
            .get("child")
            .expect("recorded")
            .start_seq;
        assert!(seq != 0);
        assert!(matches!(
            ctl.hover_target_at(area.x, area.y),
            HoverTarget::Content(ClickTarget::Subagent { .. })
        ));
    }

    #[tokio::test]
    pub(crate) async fn hover_copy_targets_follow_row_kinds() {
        use crate::interactive::copy::CopyTargetKind;
        use crate::transcript::{EntryKind, HistoryLine, Role};
        let mut ctl = hover_controller(0).await;
        ctl.pending_scroll
            .push(HistoryLine::new_role("❯ ask", Role::Accent).with_kind(EntryKind::User));
        ctl.pending_scroll.push(HistoryLine::markdown("intro"));
        ctl.pending_scroll.push(HistoryLine::markdown("```rust"));
        ctl.pending_scroll.push(HistoryLine::markdown("let a = 1;"));
        ctl.pending_scroll.push(HistoryLine::markdown("```"));
        ctl.pending_scroll.push(HistoryLine::markdown("tail"));
        ctl.pending_scroll.push(
            HistoryLine::new_role("💭 thinking", Role::Muted).with_kind(EntryKind::Reasoning),
        );
        ctl.settle_scrollback();
        ctl.content_version = ctl.content_version.wrapping_add(1);
        let scrollback = std::mem::take(&mut ctl.scrollback);
        ctl.prep.sync_replace(&scrollback, 30, ctl.content_version);
        ctl.scrollback = scrollback;
        let area = Rect::new(0, 0, 30, 10);
        ctl.last_scroll_area = Some(area);
        let kind_at = |ctl: &InteractiveController, row: u16| match ctl.hover_target_at(2, row) {
            HoverTarget::Copy { kind, .. } => Some(kind),
            _ => None,
        };
        assert_eq!(kind_at(&ctl, 0), Some(CopyTargetKind::User));
        assert_eq!(kind_at(&ctl, 1), Some(CopyTargetKind::Message));
        assert_eq!(kind_at(&ctl, 3), Some(CopyTargetKind::Code));
        // Markdown rendering can add display rows after the fence, so
        // the reasoning entry is checked by scrollback index instead
        // of a fixed display row.
        let last = ctl.scrollback.len() - 1;
        assert_eq!(
            ctl.copy_target_at_index(last),
            Some(CopyTargetKind::Reasoning)
        );
        // The glyph rect is the last text cell only: hits elsewhere on
        // the row still resolve to the same copy target.
        assert!(ctl.copy_glyph_contains(29, 3));
        assert!(!ctl.copy_glyph_contains(2, 3));
    }
}
