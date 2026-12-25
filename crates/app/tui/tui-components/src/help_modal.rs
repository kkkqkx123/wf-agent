//! Help modal derived from the command registry.
//!
//! Scrollable through the shared viewer shell: `j/k`, arrows and
//! PageUp/PageDown move the window, the first row carries the position
//! indicator, and the hint line stays pinned at the bottom. The modal
//! is transparent: the screen behind it keeps rendering so the user can
//! read the shortcut in context.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

use crate::modal::{
    centered_rect, scroll_key, Modal, ModalAction, ModalMouse, ModalMouseKind, ModalResult, Scroll,
};
use tui_core::command::{help_sections, plugin_help_sections, RuntimeCommand};
use tui_core::keymap::{CKey, Key};
use tui_style::theme::Theme;

fn to_color(rgb: tui_style::theme::Rgb) -> Color {
    Color::Rgb(rgb.r, rgb.g, rgb.b)
}

/// Fallback viewport rows before the first draw publishes one.
const FALLBACK_VIEW_ROWS: usize = 20;

/// Help modal listing every command in the registry.
pub struct HelpModal {
    plugins: Vec<RuntimeCommand>,
    scroll: Scroll,
    /// Content rows of the last draw, for page-step sizing.
    view_rows: usize,
}

impl Default for HelpModal {
    fn default() -> Self {
        Self {
            plugins: Vec::new(),
            scroll: Scroll::default(),
            view_rows: FALLBACK_VIEW_ROWS,
        }
    }
}

impl HelpModal {
    pub fn new() -> Self {
        Self::default()
    }

    /// Help modal with plugin rows appended after the builtin groups.
    /// Titles carry the declaration origin so shadowing stays visible.
    pub fn with_plugins(plugins: Vec<RuntimeCommand>) -> Self {
        Self {
            plugins,
            ..Self::default()
        }
    }

    /// All help lines: group headers and `keys - title` rows, builtins
    /// first, then plugin groups.
    fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        for (group, rows) in help_sections() {
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.push(format!("{group}:"));
            for row in rows {
                lines.push(format!("  {} - {}", row.keys, row.title));
            }
        }
        for (group, rows) in plugin_help_sections(&self.plugins) {
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.push(format!("{group}:"));
            for row in rows {
                lines.push(format!("  {} - {}", row.keys, row.title));
            }
        }
        // Selection notes: facts no single command row can carry, kept
        // short enough to survive the modal width unclipped.
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push("Selection notes:".to_string());
        lines.push("  With mouse capture off, drag selection copies the terminal's".to_string());
        lines.push("  own screen text (borders, scrollbars, soft wraps included).".to_string());
        lines.push("  Keyboard selection and semantic copy are unaffected.".to_string());
        lines
    }

    fn view(&self) -> usize {
        if self.view_rows == 0 {
            FALLBACK_VIEW_ROWS
        } else {
            self.view_rows
        }
    }
}

impl Modal for HelpModal {
    fn title(&self) -> &str {
        "Help"
    }

    fn is_transparent(&self) -> bool {
        true
    }

    fn draw(&mut self, frame: &mut Frame, area: Rect, theme: &Theme) {
        let centered = centered_rect(70, 70, area);
        let block = Block::default()
            .title(" Help (?) ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(to_color(theme.accent)));
        let inner = block.inner(centered);
        frame.render_widget(block, centered);
        if inner.height == 0 {
            return;
        }
        // One pinned hint row at the bottom; the text window scrolls above it.
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(inner);
        self.view_rows = usize::from(chunks[0].height);
        let lines = self.lines();
        let total = lines.len();
        let view = self.view();
        let top = self.scroll.offset().min(total.saturating_sub(view));
        let end = (top + view).min(total);
        let visible: Vec<Line<'static>> = lines[top..end]
            .iter()
            .map(|line| Line::from(line.clone()))
            .collect();
        frame.render_widget(
            Paragraph::new(visible).style(Style::default().fg(to_color(theme.fg))),
            chunks[0],
        );
        let first = if total == 0 { 0 } else { top + 1 };
        let hint = format!("j/k · PgUp/PgDn scroll · {first}-{end}/{total} · q/Esc close");
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                hint,
                Style::default().fg(to_color(theme.muted)),
            ))),
            chunks[1],
        );
    }

    fn handle_key(&mut self, key: Key) -> ModalAction {
        let total = self.lines().len();
        let view = self.view();
        if scroll_key(&mut self.scroll, key, total, view) {
            return ModalAction::Stay;
        }
        match key.code {
            CKey::Esc => ModalAction::Close(ModalResult::Dismissed),
            CKey::Char('q') | CKey::Char('?') => ModalAction::Close(ModalResult::Dismissed),
            _ => ModalAction::Stay,
        }
    }

    fn handle_mouse(&mut self, kind: ModalMouseKind, _col: u16, _row: u16) -> ModalMouse {
        let total = self.lines().len();
        let view = self.view();
        match kind {
            ModalMouseKind::ScrollUp => {
                self.scroll.up(1);
                ModalMouse::Changed
            }
            ModalMouseKind::ScrollDown => {
                self.scroll.down(total, view, 1);
                ModalMouse::Changed
            }
            _ => ModalMouse::Ignored,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn help_scrolls_and_keeps_the_hint_pinned() {
        let theme = Theme::dark_default();
        let mut modal = HelpModal::new();
        let backend = TestBackend::new(80, 12);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| modal.draw(frame, frame.area(), &theme))
            .expect("draw");
        // Page down twice through the real key path.
        assert_eq!(
            modal.handle_key(Key::plain(CKey::PageDown)),
            ModalAction::Stay
        );
        assert!(modal.scroll.offset() > 0, "help scrolled");
        terminal
            .draw(|frame| modal.draw(frame, frame.area(), &theme))
            .expect("redraw");
        let buf = terminal.backend().buffer();
        let text: String = (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("PgUp/PgDn scroll"), "hint pinned:\n{text}");
        assert!(text.contains("close"), "hint row visible:\n{text}");
        // End reaches the last lines near the registry tail.
        modal.handle_key(Key::plain(CKey::End));
        assert!(modal.scroll.offset() > 0);
    }
}
