//! Read-only text viewer and diff viewer modals.

use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::Frame;

use crate::modal::{
    area_rows, render_viewer, scroll_key, Modal, ModalAction, ModalMouse, ModalMouseKind,
    ModalResult, Scroll,
};
use std::sync::Arc;

use crate::scrollbar;
use tui_core::keymap::{CKey, Key};
use tui_core::selectable_panel::SelectablePanel;
use tui_style::theme::Theme;

fn to_color(rgb: tui_style::theme::Rgb) -> Color {
    Color::Rgb(rgb.r, rgb.g, rgb.b)
}

/// Hint line shared by both read-only viewers.
const VIEWER_HINT: &str =
    "drag select · Alt+click add · j/k scroll · PgUp/PgDn page · q close · Ctrl+Y copy";

/// Shared mouse routing for a read-only viewer: the selection lives inside
/// the panel at logical coordinates, so scrolling never moves it.
fn viewer_mouse(
    panel: &mut SelectablePanel,
    content: Rect,
    scroll: &mut Scroll,
    add_mode: &mut bool,
    kind: ModalMouseKind,
    col: u16,
    row: u16,
) -> ModalMouse {
    if content.width == 0 || content.height == 0 {
        return ModalMouse::Ignored;
    }
    let inside = col >= content.x
        && col < content.x.saturating_add(content.width)
        && row >= content.y
        && row < content.y.saturating_add(content.height);
    let view = usize::from(content.height.max(1));
    let total = panel.total_rows();
    let top = scrollbar::clamp_top(scroll.offset(), total, view) as u16;
    match kind {
        ModalMouseKind::Press => {
            if !inside {
                return ModalMouse::Ignored;
            }
            *add_mode = false;
            if panel.begin((col, row), content, top) {
                ModalMouse::Changed
            } else {
                ModalMouse::Ignored
            }
        }
        ModalMouseKind::PressAdd => {
            if !inside {
                return ModalMouse::Ignored;
            }
            *add_mode = true;
            if panel.begin_region((col, row), content, top) {
                ModalMouse::Changed
            } else {
                ModalMouse::Ignored
            }
        }
        ModalMouseKind::Drag => {
            if panel.extend((col, row), content, top) {
                ModalMouse::Changed
            } else {
                ModalMouse::Ignored
            }
        }
        ModalMouseKind::Release => {
            // An add region is frozen without copying: the user is still
            // building the set and copies it with the copy key.
            if *add_mode {
                *add_mode = false;
                panel.commit();
                return ModalMouse::Changed;
            }
            let text = panel.selected_text();
            panel.commit();
            text.map_or(ModalMouse::Ignored, ModalMouse::Copy)
        }
        ModalMouseKind::ScrollUp => {
            scroll.up(1);
            ModalMouse::Changed
        }
        ModalMouseKind::ScrollDown => {
            scroll.down(total, view, 1);
            ModalMouse::Changed
        }
    }
}

/// Read-only text viewer over source lines. Display rows are reflowed at
/// the painted width (border inset) and cached per width, so long lines
/// stay reachable by scrolling at any terminal size and resize reflows
/// instead of clipping at the construction width.
pub struct FileViewer {
    title: String,
    source: Vec<crate::transcript::HistoryLine>,
    /// Logical-line text selection geometry and whole-content copy run
    /// over, computed once from the source entries.
    logical_text: Arc<str>,
    laid_rows: Vec<Line<'static>>,
    laid_width: u16,
    scroll: Scroll,
    panel: SelectablePanel,
    /// Content rectangle painted by the last frame.
    content: Rect,
    /// The press that started the active drag asked to add a region.
    add_mode: bool,
}

impl FileViewer {
    pub fn new(title: impl Into<String>, content: &str) -> Self {
        let source: Vec<crate::transcript::HistoryLine> = content
            .lines()
            .map(|line| crate::transcript::HistoryLine::new(line.to_string()))
            .collect();
        let logical_text = logical_text_of(&source);
        Self {
            title: title.into(),
            source,
            logical_text,
            laid_rows: Vec::new(),
            laid_width: 0,
            scroll: Scroll::default(),
            panel: clip_panel(),
            content: Rect::default(),
            add_mode: false,
        }
    }

    /// Build a viewer from history lines, reusing the scrollback reflow so the
    /// modal wraps exactly like the transcript does.
    pub fn from_history_lines(
        title: impl Into<String>,
        lines: &[crate::transcript::HistoryLine],
        width: u16,
    ) -> Self {
        let source = lines.to_vec();
        let (laid_rows, laid_width) = if width > 0 {
            let laid: Vec<Line<'static>> = source
                .iter()
                .flat_map(|line| line.display_lines(width))
                .collect();
            (laid, width)
        } else {
            (Vec::new(), 0)
        };
        let logical_text = logical_text_of(&source);
        Self {
            title: title.into(),
            source,
            logical_text,
            laid_rows,
            laid_width,
            scroll: Scroll::default(),
            panel: clip_panel(),
            content: Rect::default(),
            add_mode: false,
        }
    }

    /// Rebuild display rows when the painted width changed. Selection
    /// geometry runs over logical lines, so a reflow keeps the same
    /// characters selected.
    fn ensure_layout(&mut self, width: u16) {
        if width == 0 || width == self.laid_width {
            return;
        }
        self.laid_rows = self
            .source
            .iter()
            .flat_map(|line| line.display_lines(width))
            .collect();
        self.laid_width = width;
    }

    pub fn row_count(&self) -> usize {
        if self.laid_width > 0 {
            self.laid_rows.len()
        } else {
            self.source.len()
        }
    }

    /// Plain-text content for the viewer copy key: the logical lines,
    /// independent of layout state.
    pub fn copy_text(&self) -> String {
        self.logical_text.to_string()
    }
}

/// Logical-line text of a viewer source: each entry contributes its
/// structured plain lines, soft wraps never enter the text.
fn logical_text_of(source: &[crate::transcript::HistoryLine]) -> Arc<str> {
    let joined = source
        .iter()
        .flat_map(|line| line.logical_plain_lines())
        .collect::<Vec<_>>()
        .join("\n");
    Arc::from(joined.as_str())
}

/// Selection panel over logical lines: soft wraps are geometry only,
/// so a resize keeps the selected characters stable.
fn clip_panel() -> SelectablePanel {
    SelectablePanel::new()
}

impl Modal for FileViewer {
    fn title(&self) -> &str {
        &self.title
    }

    fn draw(&mut self, frame: &mut Frame, area: Rect, theme: &Theme) {
        self.ensure_layout(area.width.saturating_sub(2).max(1));
        self.content = render_viewer(
            frame,
            area,
            (&self.title, VIEWER_HINT),
            &self.laid_rows,
            &self.scroll,
            Some(&mut self.panel),
            Some(self.logical_text.clone()),
            theme,
        );
    }

    fn handle_mouse(&mut self, kind: ModalMouseKind, col: u16, row: u16) -> ModalMouse {
        viewer_mouse(
            &mut self.panel,
            self.content,
            &mut self.scroll,
            &mut self.add_mode,
            kind,
            col,
            row,
        )
    }

    fn clear_selection(&mut self) {
        self.panel.clear_selection();
    }

    fn copy_source(&self) -> Option<String> {
        self.panel
            .selected_text()
            .or_else(|| Some(self.copy_text()))
    }

    fn handle_key(&mut self, key: Key) -> ModalAction {
        let view = if self.content.height > 0 {
            usize::from(self.content.height)
        } else {
            area_rows(20)
        };
        let total = self.row_count();
        if scroll_key(&mut self.scroll, key, total, view) {
            return ModalAction::Stay;
        }
        match key.code {
            CKey::Esc if self.panel.has_selection() => {
                self.panel.clear_selection();
                ModalAction::Stay
            }
            CKey::Esc | CKey::Char('q') => ModalAction::Close(ModalResult::Dismissed),
            _ => ModalAction::Stay,
        }
    }
}

/// Sign of one diff row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffSign {
    Add,
    Remove,
    Context,
    Hunk,
}

impl DiffSign {
    fn style(&self, theme: &Theme) -> Style {
        match self {
            Self::Add => Style::default().fg(to_color(theme.add)),
            Self::Remove => Style::default().fg(to_color(theme.remove)),
            Self::Hunk => Style::default().fg(to_color(theme.accent)),
            Self::Context => Style::default().fg(to_color(theme.fg)),
        }
    }
}

/// One row of a diff: a sign plus its text.
#[derive(Debug, Clone)]
pub struct DiffRow {
    pub sign: DiffSign,
    pub text: String,
}

/// Side-free diff viewer: unified diff in, coloured rows out.
pub struct DiffViewer {
    title: String,
    rows: Vec<DiffRow>,
    /// Logical-line text selection geometry and whole-content copy run
    /// over: one logical line per diff row.
    logical_text: Arc<str>,
    laid_rows: Vec<Line<'static>>,
    laid_width: u16,
    scroll: Scroll,
    panel: SelectablePanel,
    /// Content rectangle painted by the last frame.
    content: Rect,
    /// The press that started the active drag asked to add a region.
    add_mode: bool,
}

impl DiffViewer {
    pub fn new(title: impl Into<String>, rows: Vec<DiffRow>) -> Self {
        let logical_text: Arc<str> = Arc::from(
            rows.iter()
                .map(|row| row.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")
                .as_str(),
        );
        Self {
            title: title.into(),
            rows,
            logical_text,
            laid_rows: Vec::new(),
            laid_width: 0,
            scroll: Scroll::default(),
            panel: clip_panel(),
            content: Rect::default(),
            add_mode: false,
        }
    }

    /// Parse a unified diff (`+`/`-`/`@@`/context) into coloured rows.
    pub fn from_unified(title: impl Into<String>, diff: &str) -> Self {
        let rows = diff
            .lines()
            .map(|line| {
                let (sign, text) = if let Some(rest) = line.strip_prefix("@@") {
                    (DiffSign::Hunk, format!("@@{rest}"))
                } else if let Some(rest) = line.strip_prefix('+') {
                    (DiffSign::Add, format!("+{rest}"))
                } else if let Some(rest) = line.strip_prefix('-') {
                    (DiffSign::Remove, format!("-{rest}"))
                } else {
                    (DiffSign::Context, line.to_string())
                };
                DiffRow { sign, text }
            })
            .collect();
        Self::new(title, rows)
    }

    pub fn row_count(&self) -> usize {
        if self.laid_width > 0 {
            self.laid_rows.len()
        } else {
            self.rows.len()
        }
    }

    /// Plain-text content for the viewer copy key: the logical rows.
    pub fn copy_text(&self) -> String {
        self.logical_text.to_string()
    }

    /// Theme-coloured display lines for the current diff at `width`:
    /// long rows wrap on grapheme boundaries so their tails stay
    /// reachable by scrolling.
    fn display_lines_at(&self, theme: &Theme, width: usize) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for row in &self.rows {
            let style = row.sign.style(theme);
            for segment in crate::data_table::wrap_line(&row.text, width.max(1)) {
                lines.push(Line::from(Span::styled(segment, style)));
            }
        }
        lines
    }

    /// Rebuild display rows when the painted width changed. Selection
    /// geometry runs over logical rows, so it survives the reflow.
    fn ensure_layout(&mut self, width: u16, theme: &Theme) {
        if width == 0 || width == self.laid_width {
            return;
        }
        self.laid_rows = self.display_lines_at(theme, usize::from(width));
        self.laid_width = width;
    }
}

impl Modal for DiffViewer {
    fn title(&self) -> &str {
        &self.title
    }

    fn draw(&mut self, frame: &mut Frame, area: Rect, theme: &Theme) {
        self.ensure_layout(area.width.saturating_sub(2).max(1), theme);
        self.content = render_viewer(
            frame,
            area,
            (&self.title, VIEWER_HINT),
            &self.laid_rows,
            &self.scroll,
            Some(&mut self.panel),
            Some(self.logical_text.clone()),
            theme,
        );
    }

    fn handle_mouse(&mut self, kind: ModalMouseKind, col: u16, row: u16) -> ModalMouse {
        viewer_mouse(
            &mut self.panel,
            self.content,
            &mut self.scroll,
            &mut self.add_mode,
            kind,
            col,
            row,
        )
    }

    fn clear_selection(&mut self) {
        self.panel.clear_selection();
    }

    fn copy_source(&self) -> Option<String> {
        self.panel
            .selected_text()
            .or_else(|| Some(self.copy_text()))
    }

    fn handle_key(&mut self, key: Key) -> ModalAction {
        let view = if self.content.height > 0 {
            usize::from(self.content.height)
        } else {
            area_rows(20)
        };
        let total = self.row_count();
        if scroll_key(&mut self.scroll, key, total, view) {
            return ModalAction::Stay;
        }
        match key.code {
            CKey::Esc if self.panel.has_selection() => {
                self.panel.clear_selection();
                ModalAction::Stay
            }
            CKey::Esc | CKey::Char('q') => ModalAction::Close(ModalResult::Dismissed),
            _ => ModalAction::Stay,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn draw_viewer(viewer: &mut FileViewer) {
        let theme = Theme::dark_default();
        let mut terminal = Terminal::new(TestBackend::new(32, 10)).expect("terminal");
        terminal
            .draw(|frame| viewer.draw(frame, frame.area(), &theme))
            .expect("draw");
    }

    #[test]
    fn viewer_drag_selects_visible_text() {
        let mut viewer = FileViewer::new("readme", "hello world\nsecond line");
        draw_viewer(&mut viewer);
        let content = viewer.content;
        assert_eq!(
            viewer.handle_mouse(ModalMouseKind::Press, content.x, content.y),
            ModalMouse::Changed
        );
        assert_eq!(
            viewer.handle_mouse(ModalMouseKind::Drag, content.x + 4, content.y),
            ModalMouse::Changed
        );
        match viewer.handle_mouse(ModalMouseKind::Release, content.x + 4, content.y) {
            ModalMouse::Copy(text) => assert_eq!(text, "hello"),
            other => panic!("expected copy, got {other:?}"),
        }
    }

    #[test]
    fn alt_click_keeps_disjoint_regions_and_copies_together() {
        let mut viewer = FileViewer::new("readme", "alpha\nbeta\ngamma");
        draw_viewer(&mut viewer);
        let content = viewer.content;
        viewer.handle_mouse(ModalMouseKind::Press, content.x, content.y);
        viewer.handle_mouse(ModalMouseKind::Drag, content.x + 4, content.y);
        viewer.handle_mouse(ModalMouseKind::Release, content.x + 4, content.y);

        assert_eq!(
            viewer.handle_mouse(ModalMouseKind::PressAdd, content.x, content.y + 2),
            ModalMouse::Changed
        );
        viewer.handle_mouse(ModalMouseKind::Drag, content.x + 4, content.y + 2);
        assert_eq!(
            viewer.handle_mouse(ModalMouseKind::Release, content.x + 4, content.y + 2),
            ModalMouse::Changed,
            "an added region is frozen without copying"
        );
        assert_eq!(viewer.copy_source().as_deref(), Some("alpha\ngamma"));
    }

    #[test]
    fn diff_viewer_parses_unified_diff() {
        let viewer =
            DiffViewer::from_unified("diff", "@@ -1,2 +1,2 @@\n context\n-removed\n+added\n");
        assert_eq!(viewer.row_count(), 4);
        let mut viewer = viewer;
        assert_eq!(
            viewer.handle_key(Key::plain(CKey::Char('q'))),
            ModalAction::Close(ModalResult::Dismissed)
        );
    }

    #[test]
    fn file_viewer_splits_content_into_rows() {
        let viewer = FileViewer::new("readme", "one\ntwo\nthree");
        assert_eq!(viewer.row_count(), 3);
    }

    #[test]
    fn viewers_expose_plain_copy_text() {
        let file = FileViewer::new("readme", "one\ntwo");
        assert_eq!(file.copy_text(), "one\ntwo");
        let diff = DiffViewer::from_unified("diff", "@@ -1 +1 @@\n-removed\n+added\n");
        assert_eq!(diff.copy_text(), "@@ -1 +1 @@\n-removed\n+added");
        use crate::modal::Modal;
        assert!(file.copy_source().is_some());
        assert!(diff.copy_source().is_some());
    }
}
