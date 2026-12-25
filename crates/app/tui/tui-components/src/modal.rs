//! Modal overlays and the modal stack.
//!
//! A modal is a short-lived overlay that owns the keyboard until it closes
//! with a [`ModalResult`]. Pushing through
//! [`ModalStack::push_with_result`] returns a oneshot receiver: the caller can
//! await the user's answer while the event loop keeps drawing. Dropping the
//! stack (on shutdown) drops the sender, so waiting tasks resolve with
//! `RecvError` instead of hanging.
//!
//! Dynamic dispatch rationale: the modal stack is the single dynamic
//! dispatch in the TUI. Modals are heterogeneous (confirm, help, picker,
//! password, question) and open/close at runtime in any order, so a closed
//! enum would force the shell to know every modal type. `Box<dyn Modal>`
//! isolates that openness to one stack; every other view uses concrete
//! types.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;
use tokio::sync::oneshot;

use tui_core::keymap::{CKey, Key};
use tui_core::selectable_panel::SelectablePanel;
use tui_style::theme::{Rgb, Theme};

use crate::scrollbar;

/// Convert one theme color value into a ratatui color.
fn to_color(rgb: Rgb) -> ratatui::style::Color {
    ratatui::style::Color::Rgb(rgb.r, rgb.g, rgb.b)
}

/// Result of a modal interaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalResult {
    Confirmed,
    Cancelled,
    Dismissed,
    /// Closed carrying a payload: picked id, typed secret, chosen path.
    Value(String),
}

/// Mouse gesture kinds a modal can receive. Modals expose primitives instead
/// of a terminal event type so this crate stays independent of the backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalMouseKind {
    /// Button pressed.
    Press,
    /// Button pressed with the add modifier: keep the existing selection and
    /// start another region.
    PressAdd,
    /// Button held while moving.
    Drag,
    /// Button released.
    Release,
    /// Wheel up.
    ScrollUp,
    /// Wheel down.
    ScrollDown,
}

/// Result of one mouse gesture inside a modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalMouse {
    /// The modal does not use this gesture.
    Ignored,
    /// Selection or viewport changed: a repaint is due.
    Changed,
    /// A drag release produced text for the shell clipboard pipeline.
    Copy(String),
}

/// Behavior of a modal component.
pub trait Modal {
    fn title(&self) -> &str;
    fn draw(&mut self, frame: &mut Frame, area: Rect, theme: &Theme);
    fn handle_key(&mut self, key: Key) -> ModalAction;
    /// Handle one mouse gesture in terminal cell coordinates. Read-only
    /// viewers use it for drag selection; other modals ignore it.
    fn handle_mouse(&mut self, _kind: ModalMouseKind, _col: u16, _row: u16) -> ModalMouse {
        ModalMouse::Ignored
    }

    /// Drop any mouse selection held by the modal, if applicable.
    fn clear_selection(&mut self) {}
    /// Transparent modals skip the `Clear` pass so the underlying screen keeps
    /// showing through the overlay. Overlays that must fully hide the screen
    /// (confirmations, pickers) stay opaque.
    fn is_transparent(&self) -> bool {
        false
    }
    /// Full text behind a read-only viewer, if any. The shell copies this
    /// on the viewer copy key; modals without copyable content return
    /// `None` and keep the key for themselves.
    fn copy_source(&self) -> Option<String> {
        None
    }
    /// Insert a bracketed-paste body as text. Text-entry modals accept
    /// it single-line; every other modal refuses by default.
    fn append_paste(&mut self, _text: &str) -> bool {
        false
    }
}

/// Action after handling a key in a modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalAction {
    Stay,
    Close(ModalResult),
}

/// One entry on the stack: the modal plus its optional result channel.
struct ModalEntry {
    modal: Box<dyn Modal + Send>,
    result: Option<oneshot::Sender<ModalResult>>,
}

/// A stack of modals with oneshot result channels.
pub struct ModalStack {
    stack: Vec<ModalEntry>,
    /// Monotonic revision bumped whenever the visible modal content can
    /// change (push, pop, close, mouse change, paste). The shell grades
    /// static modals from this instead of repainting full frames every
    /// tick.
    revision: u64,
}

impl Default for ModalStack {
    fn default() -> Self {
        Self::new()
    }
}

impl ModalStack {
    pub fn new() -> Self {
        Self {
            stack: Vec::new(),
            revision: 0,
        }
    }

    /// Current revision; changes whenever the modal surface may differ.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn push(&mut self, modal: Box<dyn Modal + Send>) {
        self.stack.push(ModalEntry {
            modal,
            result: None,
        });
        self.revision = self.revision.wrapping_add(1);
    }

    /// Push a modal and receive the channel its result is delivered on.
    pub fn push_with_result(
        &mut self,
        modal: Box<dyn Modal + Send>,
    ) -> oneshot::Receiver<ModalResult> {
        let (tx, rx) = oneshot::channel();
        self.stack.push(ModalEntry {
            modal,
            result: Some(tx),
        });
        self.revision = self.revision.wrapping_add(1);
        rx
    }

    pub fn pop(&mut self) -> Option<Box<dyn Modal + Send>> {
        let popped = self.stack.pop().map(|entry| entry.modal);
        if popped.is_some() {
            self.revision = self.revision.wrapping_add(1);
        }
        popped
    }

    /// Drop every modal, resolving pending waiters with `RecvError` (which
    /// callers map to `Cancelled`).
    pub fn clear(&mut self) {
        if !self.stack.is_empty() {
            self.stack.clear();
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    pub fn len(&self) -> usize {
        self.stack.len()
    }

    pub fn top_mut(&mut self) -> Option<&mut (dyn Modal + Send + '_)> {
        self.stack
            .last_mut()
            .map(|entry| entry.modal.as_mut() as &mut (dyn Modal + Send))
    }

    /// Offer a paste body to the top modal. Returns whether it landed.
    pub fn append_paste(&mut self, text: &str) -> bool {
        let landed = match self.stack.last_mut() {
            Some(entry) => entry.modal.append_paste(text),
            None => false,
        };
        if landed {
            self.revision = self.revision.wrapping_add(1);
        }
        landed
    }

    /// Full text behind the top read-only viewer, if it has any.
    pub fn copy_source(&self) -> Option<String> {
        self.stack.last()?.modal.copy_source()
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect, theme: &Theme) {
        let Some(top) = self.stack.last_mut() else {
            return;
        };
        if !top.modal.is_transparent() {
            frame.render_widget(Clear, area);
        }
        top.modal.draw(frame, area, theme);
    }

    /// Route one mouse gesture to the top modal.
    pub fn handle_mouse(&mut self, kind: ModalMouseKind, col: u16, row: u16) -> ModalMouse {
        let outcome = match self.stack.last_mut() {
            Some(entry) => entry.modal.handle_mouse(kind, col, row),
            None => ModalMouse::Ignored,
        };
        if !matches!(outcome, ModalMouse::Ignored) {
            self.revision = self.revision.wrapping_add(1);
        }
        outcome
    }

    pub fn clear_selection(&mut self) {
        if let Some(entry) = self.stack.last_mut() {
            entry.modal.clear_selection();
        }
    }

    pub fn handle_key(&mut self, key: Key) -> Option<ModalResult> {
        let top = self.stack.last_mut()?;
        match top.modal.handle_key(key) {
            ModalAction::Stay => None,
            ModalAction::Close(result) => {
                self.revision = self.revision.wrapping_add(1);
                let entry = self.stack.pop().expect("entry present after handling");
                if let Some(tx) = entry.result {
                    let _ = tx.send(result.clone());
                }
                Some(result)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Scroll helpers shared by the read-only viewers
// ---------------------------------------------------------------------------

/// Vertical scroll offset shared by the file and diff viewers.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Scroll {
    offset: usize,
}

impl Scroll {
    pub(crate) fn offset(&self) -> usize {
        self.offset
    }

    pub(crate) fn up(&mut self, step: usize) {
        self.offset = self.offset.saturating_sub(step);
    }

    pub(crate) fn down(&mut self, total: usize, view: usize, step: usize) {
        let max = total.saturating_sub(view);
        self.offset = (self.offset + step).min(max);
    }

    pub(crate) fn home(&mut self) {
        self.offset = 0;
    }

    pub(crate) fn end(&mut self, total: usize, view: usize) {
        self.offset = total.saturating_sub(view);
    }
}

// ---------------------------------------------------------------------------
// Single-line input editing shared by the prompt and password modals
// ---------------------------------------------------------------------------

/// Insert one character at the byte cursor, advancing past it.
pub(crate) fn insert_at_cursor(input: &mut String, cursor: &mut usize, c: char) {
    let mut buf = [0u8; 4];
    input.insert_str(*cursor, c.encode_utf8(&mut buf));
    *cursor += c.len_utf8();
}

/// Delete the grapheme before the cursor.
pub(crate) fn backspace_at_cursor(input: &mut String, cursor: &mut usize) {
    use unicode_segmentation::UnicodeSegmentation;
    if *cursor == 0 {
        return;
    }
    let start = input[..*cursor]
        .graphemes(true)
        .next_back()
        .map(|g| *cursor - g.len())
        .unwrap_or(0);
    input.replace_range(start..*cursor, "");
    *cursor = start;
}

/// Delete the grapheme at the cursor.
pub(crate) fn delete_at_cursor(input: &mut String, cursor: &mut usize) {
    use unicode_segmentation::UnicodeSegmentation;
    if *cursor >= input.len() {
        return;
    }
    let end = input[*cursor..]
        .graphemes(true)
        .next()
        .map(|g| *cursor + g.len())
        .unwrap_or(input.len());
    input.replace_range(*cursor..end, "");
}

/// Move the cursor one grapheme left/right (byte offsets, clamped).
pub(crate) fn cursor_left(input: &str, cursor: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    if cursor == 0 {
        return 0;
    }
    input[..cursor.min(input.len())]
        .graphemes(true)
        .next_back()
        .map(|g| cursor - g.len())
        .unwrap_or(0)
}

pub(crate) fn cursor_right(input: &str, cursor: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    if cursor >= input.len() {
        return input.len();
    }
    input[cursor..]
        .graphemes(true)
        .next()
        .map(|g| cursor + g.len())
        .unwrap_or(input.len())
}

/// The visible tail window of a single-line input around the cursor:
/// the slice of `text` that fits `avail` columns while keeping the
/// cursor (drawn as a block marker) on screen. Grapheme boundaries are
/// never split. When everything fits, the whole text plus marker shows.
pub(crate) fn single_line_window(text: &str, cursor: usize, avail: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    if avail == 0 {
        return String::new();
    }
    let graphemes: Vec<&str> = text.graphemes(true).collect();
    let widths: Vec<usize> = graphemes
        .iter()
        .map(|g| crate::data_table::display_width(g))
        .collect();
    // Grapheme index the cursor sits before (cursor is a byte offset kept
    // on grapheme boundaries by the editing helpers).
    let mut cursor_idx = graphemes.len();
    let mut byte_pos = 0usize;
    for (index, grapheme) in graphemes.iter().enumerate() {
        if byte_pos >= cursor {
            cursor_idx = index;
            break;
        }
        byte_pos += grapheme.len();
    }
    let mut start = cursor_idx;
    let mut width_used = 1usize; // the cursor marker
    while start > 0 && width_used + widths[start - 1] <= avail {
        start -= 1;
        width_used += widths[start];
    }
    let mut end = cursor_idx;
    while end < graphemes.len() && width_used + widths[end] <= avail {
        width_used += widths[end];
        end += 1;
    }
    let mut out = String::new();
    for grapheme in &graphemes[start..cursor_idx] {
        out.push_str(grapheme);
    }
    out.push('\u{258f}');
    for grapheme in &graphemes[cursor_idx..end] {
        out.push_str(grapheme);
    }
    out
}

/// Shared `j/k/PageUp/PageDown/Home/End` handling for scrollable viewers.
///
/// `q` and `Esc` fall through to the caller, which decides whether the modal
/// closes.
pub(crate) fn scroll_key(scroll: &mut Scroll, key: Key, total: usize, view: usize) -> bool {
    match key.code {
        CKey::Char('j') | CKey::Down => {
            scroll.down(total, view, 1);
            true
        }
        CKey::Char('k') | CKey::Up => {
            scroll.up(1);
            true
        }
        CKey::PageDown => {
            scroll.down(total, view, view.max(1));
            true
        }
        CKey::PageUp => {
            scroll.up(view.max(1));
            true
        }
        CKey::Home => {
            scroll.home();
            true
        }
        CKey::End => {
            scroll.end(total, view);
            true
        }
        _ => false,
    }
}

/// Render a windowed list of styled rows inside a bordered block. `header`
/// carries the title and the hint line. Returns the content rectangle so
/// callers can hit-test the same cells they painted. When `panel` holds a
/// selection, its content is refreshed from the caller's logical-line
/// text (`panel_text`) at the painted width — selection geometry runs
/// over logical lines, never over the pre-wrapped display rows — and its
/// selection is restyled after the rows land.
pub(crate) fn render_viewer(
    frame: &mut Frame,
    area: Rect,
    header: (&str, &str),
    rows: &[Line<'static>],
    scroll: &Scroll,
    panel: Option<&mut SelectablePanel>,
    panel_text: Option<std::sync::Arc<str>>,
    theme: &Theme,
) -> Rect {
    let (title, hint) = header;
    let outer = Block::default()
        .title(format!(" {title} "))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(to_color(theme.accent)));
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(inner);

    let view = usize::from(chunks[0].height.max(1));
    let total = rows.len();
    let top = scrollbar::clamp_top(scroll.offset, total, view);
    let visible: Vec<Line<'static>> = rows.iter().skip(top).take(view).cloned().collect();
    let content = if scrollbar::visible_in(chunks[0], total, view) {
        let (content, gutter) = scrollbar::split_content_gutter(chunks[0]);
        frame.render_widget(Paragraph::new(visible), content);
        scrollbar::render(frame, gutter, total, view, top, theme);
        content
    } else {
        frame.render_widget(Paragraph::new(visible), chunks[0]);
        chunks[0]
    };

    if let Some(panel) = panel {
        if let Some(text) = panel_text {
            panel.set_plain(text, usize::from(content.width));
        }
        let style = Style::default().add_modifier(ratatui::style::Modifier::REVERSED);
        let buf = frame.buffer_mut();
        for (row, from, to) in panel.highlight_cells(content, top as u16) {
            if row < content.y || row >= content.y.saturating_add(content.height) {
                continue;
            }
            let end = to.min(content.x.saturating_add(content.width));
            if from >= end {
                continue;
            }
            buf.set_style(Rect::new(from, row, end - from, 1), style);
        }
    }

    let position = if rows.is_empty() {
        "(0/0)".to_string()
    } else {
        format!("({}/{})", top + 1, rows.len())
    };
    frame.render_widget(
        Paragraph::new(format!("{position}  {hint}"))
            .style(Style::default().fg(to_color(theme.muted))),
        chunks[1],
    );
    content
}

/// Conservative viewport height used when the real area is unknown.
pub(crate) fn area_rows(default: usize) -> usize {
    default
}

/// Re-export concrete modal types so existing `use crate::modal::*` works.
pub use crate::confirm_modal::ConfirmModal;
pub use crate::file_selection::{scan_dir, FileEntry, FileSelectionDialog};
pub use crate::file_viewer::{DiffRow, DiffSign, DiffViewer, FileViewer};
pub use crate::help_modal::HelpModal;
pub use crate::model_picker::{ModelPicker, SessionPicker};
pub use crate::password_modal::PasswordModal;
pub use crate::prompt_modal::PromptModal;

/// Center a rectangle covering `percent_x` x `percent_y` of `r`.
pub fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(popup_layout[1])[1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modal_stack_push_pop() {
        use crate::confirm_modal::ConfirmModal;
        use crate::help_modal::HelpModal;
        let mut stack = ModalStack::new();
        assert!(stack.is_empty());
        stack.push(Box::new(ConfirmModal::new("t", "m")));
        assert_eq!(stack.len(), 1);
        stack.push(Box::new(HelpModal::new()));
        assert_eq!(stack.len(), 2);
        let _ = stack.pop();
        assert_eq!(stack.len(), 1);
    }

    #[test]
    fn help_modal_is_transparent_and_confirm_is_not() {
        use crate::confirm_modal::ConfirmModal;
        use crate::help_modal::HelpModal;
        assert!(HelpModal::new().is_transparent());
        assert!(!ConfirmModal::new("t", "m").is_transparent());
    }

    #[tokio::test]
    async fn push_with_result_delivers_the_answer() {
        use crate::confirm_modal::ConfirmModal;
        let mut stack = ModalStack::new();
        let rx = stack.push_with_result(Box::new(ConfirmModal::new("Delete?", "Sure?")));
        assert_eq!(stack.len(), 1);
        assert_eq!(
            stack.handle_key(Key::plain(CKey::Char('y'))),
            Some(ModalResult::Confirmed)
        );
        assert!(stack.is_empty());
        assert_eq!(rx.await, Ok(ModalResult::Confirmed));
    }

    #[tokio::test]
    async fn clearing_the_stack_cancels_waiters() {
        use crate::confirm_modal::ConfirmModal;
        let mut stack = ModalStack::new();
        let rx = stack.push_with_result(Box::new(ConfirmModal::new("Delete?", "Sure?")));
        stack.clear();
        assert!(rx.await.is_err(), "dropped sender must resolve the waiter");
    }
}
