//! Single-line secret prompt modal.

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

use crate::modal::{
    backspace_at_cursor, centered_rect, cursor_left, cursor_right, delete_at_cursor,
    insert_at_cursor, single_line_window, Modal, ModalAction, ModalResult,
};
use tui_core::keymap::{CKey, Key};
use tui_style::theme::Theme;

fn to_color(rgb: tui_style::theme::Rgb) -> ratatui::style::Color {
    ratatui::style::Color::Rgb(rgb.r, rgb.g, rgb.b)
}

/// Single-line secret prompt; the buffer is rendered masked.
pub struct PasswordModal {
    title: String,
    prompt: String,
    input: String,
    /// Byte cursor into `input`, kept on grapheme boundaries.
    cursor: usize,
}

impl PasswordModal {
    pub fn new(title: impl Into<String>, prompt: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            prompt: prompt.into(),
            input: String::new(),
            cursor: 0,
        }
    }

    /// The typed secret; empty after a successful submit.
    pub fn value(&self) -> &str {
        &self.input
    }

    fn masked(&self) -> String {
        "*".repeat(self.input.chars().count())
    }

    /// Masked text with the same horizontal tail window as the prompt
    /// modal: the cursor stays visible on long secrets.
    fn masked_window(&self, avail: usize) -> String {
        let masked_cursor = self.input[..self.cursor].chars().count();
        single_line_window(&self.masked(), masked_cursor, avail)
    }
}

impl Modal for PasswordModal {
    fn title(&self) -> &str {
        &self.title
    }

    fn draw(&mut self, frame: &mut Frame, area: Rect, theme: &Theme) {
        let block = Block::default()
            .title(format!(" {} ", self.title))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(to_color(theme.error)));
        let centered = centered_rect(60, 30, area);
        let avail = usize::from(centered.width.saturating_sub(4).max(1));
        let body = format!(
            "{}\n\n> {}\n\nEnter submit · Esc cancel",
            self.prompt,
            self.masked_window(avail)
        );
        let paragraph = Paragraph::new(body).block(block).style(
            Style::default()
                .fg(to_color(theme.fg))
                .add_modifier(Modifier::BOLD),
        );
        frame.render_widget(paragraph, centered);
    }

    fn append_paste(&mut self, text: &str) -> bool {
        // Single-line field: control characters (including newlines)
        // never enter the buffer, so a pasted secret stays one line.
        let before = self.input.len();
        for c in text.chars().filter(|c| !c.is_control()) {
            insert_at_cursor(&mut self.input, &mut self.cursor, c);
        }
        self.input.len() != before
    }

    fn handle_key(&mut self, key: Key) -> ModalAction {
        match key.code {
            CKey::Enter => {
                let value = std::mem::take(&mut self.input);
                if value.is_empty() {
                    ModalAction::Close(ModalResult::Cancelled)
                } else {
                    ModalAction::Close(ModalResult::Value(value))
                }
            }
            CKey::Esc => ModalAction::Close(ModalResult::Cancelled),
            CKey::Backspace => {
                backspace_at_cursor(&mut self.input, &mut self.cursor);
                ModalAction::Stay
            }
            CKey::Delete => {
                delete_at_cursor(&mut self.input, &mut self.cursor);
                ModalAction::Stay
            }
            CKey::Left => {
                self.cursor = cursor_left(&self.input, self.cursor);
                ModalAction::Stay
            }
            CKey::Right => {
                self.cursor = cursor_right(&self.input, self.cursor);
                ModalAction::Stay
            }
            CKey::Home => {
                self.cursor = 0;
                ModalAction::Stay
            }
            CKey::End => {
                self.cursor = self.input.len();
                ModalAction::Stay
            }
            CKey::Char(c) if !key.ctrl && !key.alt => {
                insert_at_cursor(&mut self.input, &mut self.cursor, c);
                ModalAction::Stay
            }
            _ => ModalAction::Stay,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_modal_masks_and_submits() {
        let mut modal = PasswordModal::new("Token", "Enter API token");
        let _ = modal.handle_key(Key::plain(CKey::Char('a')));
        let _ = modal.handle_key(Key::plain(CKey::Char('b')));
        assert_eq!(modal.masked(), "**");
        assert_eq!(
            modal.handle_key(Key::plain(CKey::Enter)),
            ModalAction::Close(ModalResult::Value("ab".to_string()))
        );
    }
}
