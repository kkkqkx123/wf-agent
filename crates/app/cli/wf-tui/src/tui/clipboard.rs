//! Copy / paste handling for the TUI shell: composer and transcript copy
//! helpers that queue OSC 52 payloads, the post-frame flush point and the
//! bracketed-paste router.

use std::io;

use crate::terminal::{CrosstermControl, TerminalControl, TerminalGuard};

use super::input_classify::{classify_paste, PasteTarget};
use super::TuiApp;

impl TuiApp {
    /// Flush one queued copy request. Local clipboard tools run first and
    /// OSC 52 stays the fallback, so headless and remote sessions keep their
    /// existing policy gate while local sessions stop depending on
    /// emulator pass-through. Runs after `draw` returns so terminal bytes
    /// always follow a complete frame. Denied or failed writes surface as
    /// notices and never touch state.
    pub(crate) fn flush_pending_copy(
        &mut self,
        guard: &mut TerminalGuard<CrosstermControl<io::Stdout>>,
    ) {
        let Some(request) = self.pending_copy.take() else {
            return;
        };
        let Some(payload) = crate::terminal::sanitize_copy_text(&request.text) else {
            return;
        };
        if crate::clipboard::try_external_clipboard(&payload) {
            self.app
                .notice
                .set(crate::copy::success_notice(&request.label, &payload));
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        }
        if !self.copy_policy.allowed {
            self.app
                .notice
                .set(self.copy_policy.deny_notice().to_string());
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        }
        match guard.control().copy_to_clipboard(&payload) {
            Ok(()) => self
                .app
                .notice
                .set(crate::copy::success_notice(&request.label, &payload)),
            Err(err) => self.app.notice.set(format!("copy failed: {err}")),
        }
        self.pending_scope.request(crate::redraw::RedrawScope::Full);
    }

    /// Dispatch a pending clipboard read on the active session, if
    /// any. Called after the event that armed it (paste or key).
    pub(crate) fn drain_clipboard_reads(&mut self) {
        if let Some(session) = self.sessions.active_mut() {
            session.dispatch_clipboard_read();
        }
    }

    /// Route a bracketed-paste body to the currently focused input as one
    /// whole string: no shortcut semantics fire on pasted content. Returns
    /// whether the paste landed somewhere visible.
    pub(crate) fn handle_paste(&mut self, text: &str) -> bool {
        if !self.modals.is_empty() {
            // Text-entry modals accept the paste single-line; every
            // other modal keeps swallowing it.
            let normalized = crate::interactive::keys::normalize_paste(text);
            return self.modals.append_paste(&normalized);
        }
        if self.overlay == crate::overlay::OverlayMode::SearchPalette {
            let normalized = crate::interactive::keys::normalize_paste(text);
            if normalized.is_empty() {
                return false;
            }
            self.search_palette.append_paste(&normalized);
            return true;
        }
        if self.overlay == crate::overlay::OverlayMode::CommandPalette {
            let normalized = crate::interactive::keys::normalize_paste(text);
            if normalized.is_empty() {
                return false;
            }
            self.command_palette.append_paste(&normalized);
            return true;
        }
        if self.overlay == crate::overlay::OverlayMode::SessionList {
            let normalized = crate::interactive::keys::normalize_paste(text);
            if normalized.is_empty() {
                return false;
            }
            self.session_list.append_paste(&normalized);
            return true;
        }
        if self.overlay == crate::overlay::OverlayMode::SessionTree {
            let normalized = crate::interactive::keys::normalize_paste(text);
            if normalized.is_empty() {
                return false;
            }
            self.session_tree.append_paste(&normalized);
            return true;
        }
        if matches!(
            self.overlay,
            crate::overlay::OverlayMode::Sidebar | crate::overlay::OverlayMode::History
        ) {
            // Visible owners without a text input swallow the paste
            // instead of leaking it into the composer underneath.
            return true;
        }
        match classify_paste(false, self.app.screen.navigation.current_kind()) {
            PasteTarget::Swallowed | PasteTarget::Ignored => false,
            PasteTarget::Session => {
                if let Some(session) = self.sessions.active_mut() {
                    // An empty bracketed paste means the clipboard holds
                    // something the terminal cannot send as text (an
                    // image): fall back to a host clipboard read.
                    if crate::interactive::keys::normalize_paste(text)
                        .trim()
                        .is_empty()
                    {
                        session.request_clipboard_read();
                        return true;
                    }
                    session.insert_paste(text)
                } else {
                    false
                }
            }
        }
    }

    /// Copy the word at a visible display row and terminal column.
    pub(crate) fn copy_word_at(&mut self, display_row: usize, col: u16) -> bool {
        let (text, display_col) = match self.sessions.active().and_then(|session| {
            let area = session.last_scroll_area()?;
            let text = session.plain_text_for_display_row(display_row)?;
            Some((text, col.saturating_sub(area.x) as usize))
        }) {
            Some(pair) => pair,
            None => return false,
        };
        let Some(word) = crate::interactive::mouse_hit::word_at_col(&text, display_col) else {
            return false;
        };
        self.queue_selection_copy(word)
    }

    /// Copy the full logical line behind a visible display row.
    pub(crate) fn copy_line_at(&mut self, display_row: usize) -> bool {
        let Some(text) = self
            .sessions
            .active()
            .and_then(|session| session.source_text_for_display_row(display_row))
        else {
            return false;
        };
        self.queue_selection_copy(text)
    }

    /// Copy the logical transcript selection between its anchor and head,
    /// combined with any earlier Alt+Click regions. The ranges are cleared
    /// only after the payload is resolved.
    pub(crate) fn copy_transcript_selection(
        &mut self,
        selection: crate::interactive::TranscriptSelection,
        clear_after: bool,
    ) -> bool {
        let text = {
            let session = match self.sessions.active_mut() {
                Some(session) => session,
                None => return false,
            };
            if clear_after {
                session.take_transcript_selection_text(Some(selection))
            } else {
                session.selected_transcript_text_all(Some(selection))
            }
        };
        let Some(text) = text else {
            return false;
        };
        self.queue_selection_copy(text)
    }

    /// Copy one word from the composer at a click cell.
    pub(crate) fn copy_composer_word_at(&mut self, col: u16, row: u16) -> bool {
        let Some(word) = self
            .sessions
            .active()
            .and_then(|session| session.composer_word_at_cell(col, row))
        else {
            return false;
        };
        self.queue_selection_copy(word)
    }

    /// Copy the whole composer buffer. Placeholders expand to their
    /// descriptions so the clipboard stays resolvable outside the session.
    pub(crate) fn copy_composer_text(&mut self) -> bool {
        let text = match self.sessions.active() {
            Some(session) => session.composer_copy_text(),
            None => return false,
        };
        if text.trim().is_empty() {
            return false;
        }
        self.queue_selection_copy(text)
    }

    /// Queue one sanitized selection payload for the post-frame flush.
    /// Denials surface as a notice; an empty sanitized result copies nothing.
    pub(crate) fn queue_selection_copy(&mut self, text: String) -> bool {
        self.queue_selection_copy_labeled(text, "selection")
    }

    /// Queue one sanitized payload under a semantic label so the success
    /// notice names what was copied (message, code block, tool output).
    pub(crate) fn queue_selection_copy_labeled(&mut self, text: String, label: &str) -> bool {
        if !self.copy_policy.allowed {
            self.app
                .notice
                .set(self.copy_policy.deny_notice().to_string());
            return true;
        }
        let Some(clean) = crate::terminal::sanitize_copy_text(&text) else {
            return false;
        };
        self.pending_copy = Some(crate::copy::PendingCopy::new(clean, label));
        true
    }
}
