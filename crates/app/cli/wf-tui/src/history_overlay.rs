//! `Ctrl+T` history overlay: one session's scrollback, one page at a time.
//!
//! The overlay reads through the same cursor-paginated replay source the
//! interactive session uses ([`crate::replay::replay_scrollack_page`]): the tail page lands
//! when the overlay opens and a `PageUp` pinned to the oldest loaded row asks
//! for the page behind it. The window keeps the pages it has landed so a
//! later `PageUp` scrolls the rows already in memory before paging again.
//!
//! Timeline and node segments join this view once their contract exists.

use ratatui::layout::Rect;
use tui_core::panel_select::Motion;
use tui_core::selectable_panel::SelectablePanel;

use crate::pager::ReplayPager;
use crate::replay::ReplayPage;
use crate::screen_draw::HistoryOverlayView;
use crate::transcript::HistoryLine;

/// Display rows one `PageUp` / `PageDown` moves the viewport by.
pub const VIEWPORT_ROWS: usize = 10;

/// Loaded scrollback of one session plus the viewport riding on it.
#[derive(Debug, Default)]
pub struct HistoryOverlay {
    session_id: Option<String>,
    lines: Vec<HistoryLine>,
    pager: ReplayPager,
    scroll: usize,
    at_top: bool,
    loading: bool,
    error: Option<String>,
    /// Logical selection over the laid-out rows.
    panel: SelectablePanel,
    /// Text rectangle and top wrapped row of the last draw, used to map
    /// terminal cells back to logical positions.
    content: Option<Rect>,
    top_row: usize,
    /// Viewport rows of the last draw (0 before the first draw, when the
    /// page step falls back to `VIEWPORT_ROWS`).
    viewport_rows: usize,
    /// Reflow cache shared with the renderer across frames.
    reflow_cache: crate::screen_draw::HistoryReflowCache,
}

impl HistoryOverlay {
    /// Open a fresh window at the tail page of `session_id`, dropping whatever
    /// was loaded before: a window belongs to exactly one session.
    pub fn begin(&mut self, session_id: String) {
        self.session_id = Some(session_id);
        self.lines.clear();
        self.pager.begin();
        self.scroll = 0;
        self.at_top = false;
        self.loading = true;
        self.error = None;
        self.panel.clear();
        self.content = None;
        self.top_row = 0;
        self.viewport_rows = 0;
    }

    /// Session whose scrollback the window holds.
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// Take the cursor of the page behind the loaded window and mark the
    /// fetch in flight. `None` while the viewport is not at the top, a fetch
    /// is already running, or the beginning of the session was reached.
    pub fn start_earlier(&mut self) -> Option<i64> {
        if !self.at_top || !self.pager.can_load_earlier() {
            return None;
        }
        let cursor = self.pager.cursor?;
        self.pager.start_earlier();
        self.loading = true;
        Some(cursor)
    }

    /// Fold a landed page into the window. The tail page replaces the window;
    /// an earlier page is prepended above everything already loaded, which
    /// leaves a tail-relative viewport offset untouched.
    pub fn land(&mut self, page: ReplayPage, earlier: bool) {
        self.loading = false;
        self.error = None;
        // Prepending or replacing rows renumbers the laid-out lines, so the
        // logical selection no longer names the same characters: drop it.
        self.panel.clear_selection();
        if earlier {
            self.pager.land_earlier(page.has_more, page.next_before);
            let ReplayPage { lines, .. } = page;
            self.lines.splice(0..0, lines);
        } else {
            self.pager.land_initial(page.has_more, page.next_before);
            self.lines = page.lines;
            self.scroll = 0;
            self.at_top = false;
        }
    }

    /// Stop paging after a failed fetch and keep the reason for the status
    /// line; the rows already loaded stay readable.
    pub fn fail(&mut self, error: String) {
        self.pager.fail();
        self.loading = false;
        self.error = Some(error);
    }

    /// Page step: the real viewport from the last draw minus one context
    /// row, or the historical constant before the first draw.
    fn page_step(&self) -> usize {
        if self.viewport_rows == 0 {
            VIEWPORT_ROWS
        } else {
            self.viewport_rows.saturating_sub(1).max(1)
        }
    }

    /// Move the viewport one page towards the oldest loaded row.
    pub fn scroll_up(&mut self) {
        let step = self.page_step();
        self.scroll = self.scroll.saturating_add(step);
    }

    /// Move the viewport one page towards the tail.
    pub fn scroll_down(&mut self) {
        let step = self.page_step();
        self.scroll = self.scroll.saturating_sub(step);
    }

    /// Scroll by whole display rows (mouse wheel): positive moves
    /// towards the oldest loaded row, negative towards the tail.
    pub fn scroll_lines(&mut self, delta: i64) {
        if delta > 0 {
            self.scroll = self.scroll.saturating_add(delta as usize);
        } else if delta < 0 {
            self.scroll = self.scroll.saturating_sub(delta.unsigned_abs() as usize);
        }
    }

    /// Jump back to the live tail after reading history.
    pub fn jump_to_latest(&mut self) {
        self.scroll = 0;
        self.at_top = false;
    }

    /// Jump to the oldest loaded row. The offset is pinned beyond the top
    /// and clamped to the laid-out maximum on the next draw. Paging itself
    /// stays with the overlay key route, which pages when already pinned.
    pub fn jump_to_oldest(&mut self) {
        self.scroll = usize::MAX;
        self.at_top = true;
    }

    /// Pin the viewport to the window the last draw laid out: the renderer
    /// clamps the offset and reports whether it reached the oldest row.
    pub fn set_viewport(&mut self, scroll: usize, at_top: bool) {
        self.scroll = scroll;
        self.at_top = at_top;
    }

    /// Remember the text rectangle and top wrapped row of the last draw.
    pub fn set_layout(&mut self, content: Rect, top_row: usize) {
        self.viewport_rows = usize::from(content.height);
        self.content = Some(content);
        self.top_row = top_row;
    }

    /// Extract the current selection without freezing it.
    pub fn selection_text(&self) -> Option<String> {
        self.panel.selected_text()
    }

    /// Start a drag selection at a terminal cell inside the overlay content.
    pub fn begin_selection(&mut self, col: u16, row: u16) -> bool {
        let Some(area) = self.content else {
            return false;
        };
        if col < area.x
            || col >= area.x.saturating_add(area.width)
            || row < area.y
            || row >= area.y.saturating_add(area.height)
        {
            return false;
        }
        self.panel.begin((col, row), area, self.top_row as u16)
    }

    /// Move the drag cursor. Cells outside the content clamp to its edges so
    /// a drag never selects the border or the scrollbar gutter.
    pub fn extend_selection(&mut self, col: u16, row: u16) -> bool {
        let Some(area) = self.content else {
            return false;
        };
        self.panel.extend((col, row), area, self.top_row as u16)
    }

    /// Extract the dragged text and freeze the region.
    pub fn finish_selection(&mut self) -> Option<String> {
        let text = self.panel.selected_text();
        self.panel.commit();
        text
    }

    /// Whether the overlay holds any selection.
    pub fn has_selection(&self) -> bool {
        self.panel.has_selection()
    }

    /// Drop the selection but keep the loaded rows.
    pub fn clear_selection(&mut self) {
        self.panel.clear_selection();
    }

    /// Select every loaded row.
    pub fn select_all(&mut self) {
        self.panel.select_all();
    }

    /// Apply one keyboard motion to the selection cursor.
    pub fn extend_motion(&mut self, motion: Motion) -> bool {
        self.panel.extend_motion(motion)
    }

    /// Borrowed snapshot plus the panel that owns the selection.
    pub fn split(&mut self) -> (HistoryOverlayView<'_>, &mut SelectablePanel) {
        let panel = &mut self.panel;
        let cache = &mut self.reflow_cache;
        let view = HistoryOverlayView {
            session_id: self.session_id.as_deref(),
            lines: &self.lines,
            scroll: self.scroll,
            has_more: self.pager.is_partial(),
            loading: self.loading,
            error: self.error.as_deref(),
            reflow_cache: Some(cache),
        };
        (view, panel)
    }

    /// Borrowed snapshot handed to the renderer.
    pub fn view(&self) -> HistoryOverlayView<'_> {
        HistoryOverlayView {
            session_id: self.session_id.as_deref(),
            lines: &self.lines,
            scroll: self.scroll,
            has_more: self.pager.is_partial(),
            loading: self.loading,
            error: self.error.as_deref(),
            reflow_cache: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Role;

    fn page(lines: Vec<HistoryLine>, has_more: bool, next_before: Option<i64>) -> ReplayPage {
        ReplayPage {
            lines,
            tool_blocks: Vec::new(),
            next_before,
            has_more,
        }
    }

    #[test]
    fn tail_page_resets_the_viewport() {
        let mut overlay = HistoryOverlay::default();
        overlay.begin("exec-1".into());
        overlay.scroll_up();
        overlay.set_viewport(10, true);
        assert_eq!(overlay.session_id(), Some("exec-1"));

        overlay.land(
            page(
                vec![HistoryLine::new_role("tail", Role::Default)],
                true,
                Some(500),
            ),
            false,
        );
        assert_eq!(overlay.view().scroll, 0);
        assert!(overlay.view().has_more);
        assert!(!overlay.view().loading);
    }

    #[test]
    fn earlier_page_prepends_and_keeps_the_tail_offset() {
        let mut overlay = HistoryOverlay::default();
        overlay.begin("exec-1".into());
        overlay.land(
            page(
                vec![HistoryLine::new_role("newest", Role::Default)],
                true,
                Some(500),
            ),
            false,
        );
        overlay.set_viewport(10, true);

        // A fetch must be taken while the viewport sits on the oldest row.
        assert_eq!(overlay.start_earlier(), Some(500));
        // In flight: a second request would double-fetch the same page.
        assert_eq!(overlay.start_earlier(), None);
        assert!(overlay.view().loading);

        overlay.land(
            page(
                vec![HistoryLine::new_role("older", Role::Default)],
                true,
                Some(200),
            ),
            true,
        );
        let view = overlay.view();
        assert_eq!(view.lines.len(), 2);
        assert_eq!(view.lines[0].raw_lines(40), vec!["older".to_string()]);
        // The viewport counts rows above the tail, so prepending does not move it.
        assert_eq!(view.scroll, 10);
        assert!(view.has_more);
    }

    #[test]
    fn paging_stops_once_the_session_start_is_reached() {
        let mut overlay = HistoryOverlay::default();
        overlay.begin("exec-1".into());
        overlay.land(
            page(
                vec![HistoryLine::new_role("a", Role::Default)],
                true,
                Some(500),
            ),
            false,
        );
        overlay.set_viewport(10, true);
        assert_eq!(overlay.start_earlier(), Some(500));

        overlay.land(
            page(vec![HistoryLine::new_role("b", Role::Default)], false, None),
            true,
        );
        overlay.set_viewport(10, true);
        assert_eq!(overlay.start_earlier(), None);
        assert!(!overlay.view().has_more);
    }

    #[test]
    fn a_failed_fetch_keeps_the_loaded_rows() {
        let mut overlay = HistoryOverlay::default();
        overlay.begin("exec-1".into());
        overlay.land(
            page(
                vec![HistoryLine::new_role("kept", Role::Default)],
                false,
                None,
            ),
            false,
        );
        overlay.fail("network down".into());

        let view = overlay.view();
        assert_eq!(view.lines.len(), 1);
        assert_eq!(view.error, Some("network down"));
        assert!(!view.has_more);
        assert!(!view.loading);
    }

    #[test]
    fn scrolling_clamps_at_the_tail() {
        let mut overlay = HistoryOverlay::default();
        overlay.begin("exec-1".into());
        overlay.scroll_down();
        assert_eq!(overlay.view().scroll, 0);
    }

    #[test]
    fn jump_to_latest_resets_the_viewport() {
        let mut overlay = HistoryOverlay::default();
        overlay.begin("exec-1".into());
        overlay.scroll_up();
        overlay.set_viewport(10, true);
        overlay.jump_to_latest();
        assert_eq!(overlay.view().scroll, 0);
    }

    #[test]
    fn jump_to_oldest_pins_beyond_the_top_for_draw_clamp() {
        let mut overlay = HistoryOverlay::default();
        overlay.begin("exec-1".into());
        overlay.jump_to_oldest();
        assert_eq!(overlay.view().scroll, usize::MAX);
        overlay.jump_to_latest();
        assert_eq!(overlay.view().scroll, 0);
    }
}
