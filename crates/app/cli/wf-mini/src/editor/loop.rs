//! Raw-terminal prompt loop: event source, raw mode, bracketed paste and
//! redraw.

use std::io::{self, Write};
use std::sync::Arc;

use crossterm::cursor::{Hide, MoveLeft, MoveTo, MoveToColumn, MoveUp, Show};
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste, Event, EventStream};
use crossterm::style::Color;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, Clear, ClearType};
use futures::StreamExt;

use crate::suggest::{SuggestBroker, SuggestEngine};

use super::core::{
    truncate_suggestion_with_limit, CoreAction, EditorCore, EditorSnapshot, PromptEvent,
};
use super::keymap::{map_key_event, Key};
use base64::Engine;
use wf_types::message::{ImageDetail, UserImageInput};

/// What paste handling produced beyond the edited line: image
/// placeholders inserted into the buffer (for submit-time pruning when
/// the user deleted one) and notices for the session to print once
/// the raw prompt ends.
#[derive(Debug, Default)]
pub struct PasteOutcome {
    pub image_labels: Vec<String>,
    pub notices: Vec<String>,
}

/// Current terminal width for prompt layout; zero on failure so callers can
/// fall back to single-row rendering.
pub fn terminal_cols() -> u16 {
    crossterm::terminal::size()
        .map(|(cols, _)| cols)
        .unwrap_or(0)
}

/// Redraw bookkeeping across frames: rows used by the last frame and the
/// cursor row inside it, so the next frame can return to the block start.
#[derive(Debug, Default)]
struct RedrawState {
    rows: usize,
    cursor_row: usize,
}

/// Run one prompt on the raw terminal. Takes over the event stream for the
/// duration; enables raw mode (flushing any stale half-typed line first)
/// and bracketed paste, and always restores the terminal — the guard also
/// covers panics/unwinds.
pub async fn run_tty(
    mut stream: EventStream,
    snapshot: EditorSnapshot,
    engine: Arc<SuggestEngine>,
    broker: Arc<SuggestBroker>,
    staged_images: &mut Vec<UserImageInput>,
    staged_detail: Option<ImageDetail>,
) -> (PromptEvent, EventStream, PasteOutcome) {
    let mut core = EditorCore::new(snapshot, engine, broker);
    let raw = enable_raw_mode().is_ok();
    if raw {
        // Drop the half-typed line the tty driver may still hold from the
        // previous cooked phase (typed mid-turn); the channel-side drain
        // already dropped the complete lines. Crossterm exposes no flush,
        // so the termios call stays behind a unix gate.
        #[cfg(unix)]
        unsafe {
            libc::tcflush(0, libc::TCIFLUSH);
        }
    }
    let mut err = io::stderr();
    let paste = if raw {
        crossterm::execute!(err, EnableBracketedPaste).is_ok()
    } else {
        false
    };
    let guard = RawGuard { active: raw, paste };
    let mut outcome = PasteOutcome::default();
    let event = edit_loop(
        &mut stream,
        &mut core,
        staged_images,
        staged_detail,
        &mut outcome,
    )
    .await;
    drop(guard);
    let _ = err.flush();
    (event, stream, outcome)
}

async fn edit_loop(
    stream: &mut EventStream,
    core: &mut EditorCore,
    staged_images: &mut Vec<UserImageInput>,
    staged_detail: Option<ImageDetail>,
    outcome: &mut PasteOutcome,
) -> PromptEvent {
    let mut out = io::stderr();
    let mut state = RedrawState::default();
    let mut pending_read: Option<PendingRead> = None;
    redraw(&mut out, core, &mut state);
    loop {
        let taken = pending_read.take();
        let event = if let Some(mut pending) = taken {
            tokio::select! {
                biased;
                result = &mut pending.rx => {
                    let snapshot = pending.snapshot.clone();
                    drop(pending);
                    match result {
                        Ok(res) => {
                            if core.line() != snapshot {
                                outcome.notices.push(
                                    "clipboard paste discarded: input changed while reading"
                                        .to_string(),
                                );
                            } else {
                                apply_clipboard_result(
                                    core,
                                    staged_images,
                                    staged_detail,
                                    outcome,
                                    res,
                                );
                            }
                        }
                        Err(_) => outcome
                            .notices
                            .push("clipboard read failed: read cancelled".to_string()),
                    }
                    redraw(&mut out, core, &mut state);
                    continue;
                }
                next = stream.next() => {
                    pending_read = Some(pending);
                    match next {
                        Some(Ok(event)) => event,
                        _ => return PromptEvent::Eof,
                    }
                }
            }
        } else {
            match stream.next().await {
                Some(Ok(event)) => event,
                _ => return PromptEvent::Eof,
            }
        };
        match event {
            Event::Key(key) => {
                let Some(mapped) = map_key_event(key) else {
                    continue;
                };
                if mapped == Key::CtrlC && core.has_selection() {
                    let text = core.selected_expanded();
                    copy_out(&text, &mut out, outcome);
                    redraw(&mut out, core, &mut state);
                    continue;
                }
                if mapped == Key::CtrlX {
                    if core.has_selection() {
                        let text = core.selected_expanded();
                        core.cut_selection();
                        copy_out(&text, &mut out, outcome);
                    } else {
                        let text = core.cut_all();
                        copy_out(&text, &mut out, outcome);
                    }
                    redraw(&mut out, core, &mut state);
                    continue;
                }
                if mapped == Key::CtrlY {
                    if core.has_kill() {
                        core.yank();
                    } else {
                        let text = core.line_expanded();
                        copy_out(&text, &mut out, outcome);
                    }
                    redraw(&mut out, core, &mut state);
                    continue;
                }
                if mapped == Key::CtrlV {
                    start_clipboard_read(core, &mut pending_read, outcome);
                    redraw(&mut out, core, &mut state);
                    continue;
                }
                match core.handle_key(mapped) {
                    CoreAction::Continue => redraw(&mut out, core, &mut state),
                    CoreAction::ClearScreen => {
                        let _ = crossterm::execute!(out, Clear(ClearType::All), MoveTo(0, 0));
                        state = RedrawState::default();
                        redraw(&mut out, core, &mut state);
                    }
                    terminal => {
                        let _ = out.write_all(b"\r\n");
                        let _ = out.flush();
                        return match terminal {
                            CoreAction::Submit => PromptEvent::Line(core.line_expanded()),
                            CoreAction::Eof => PromptEvent::Eof,
                            CoreAction::Interrupt => PromptEvent::Interrupt,
                            CoreAction::Continue | CoreAction::ClearScreen => {
                                unreachable!("non-terminal actions handled above")
                            }
                        };
                    }
                }
            }
            Event::Paste(text) => {
                // An empty bracketed paste means the clipboard holds
                // something text cannot carry (an image): read the
                // host clipboard instead.
                if text.trim().is_empty() {
                    start_clipboard_read(core, &mut pending_read, outcome);
                } else {
                    paste_into(core, &text, staged_images, staged_detail, outcome);
                }
                redraw(&mut out, core, &mut state);
            }
            Event::Resize(cols, _) => {
                if cols > 0 {
                    core.set_term_cols(cols);
                }
                redraw(&mut out, core, &mut state);
            }
            Event::Mouse(mouse) => {
                // No mouse capture is enabled in mini: button presses stay
                // native. Wheel notches (when the terminal forwards them)
                // browse history like Up/Down without touching selection.
                use crossterm::event::MouseEventKind;
                let key = match mouse.kind {
                    MouseEventKind::ScrollUp => Some(Key::Up),
                    MouseEventKind::ScrollDown => Some(Key::Down),
                    _ => None,
                };
                if let Some(key) = key {
                    match core.handle_key(key) {
                        CoreAction::Continue => redraw(&mut out, core, &mut state),
                        CoreAction::ClearScreen => {
                            let _ = crossterm::execute!(out, Clear(ClearType::All), MoveTo(0, 0));
                            state = RedrawState::default();
                            redraw(&mut out, core, &mut state);
                        }
                        terminal => {
                            let _ = out.write_all(b"\r\n");
                            let _ = out.flush();
                            return match terminal {
                                CoreAction::Submit => PromptEvent::Line(core.line_expanded()),
                                CoreAction::Eof => PromptEvent::Eof,
                                CoreAction::Interrupt => PromptEvent::Interrupt,
                                CoreAction::Continue | CoreAction::ClearScreen => {
                                    unreachable!("non-terminal actions handled above")
                                }
                            };
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Validate loaded images against the stage, insert one placeholder
/// per entry at the cursor, and append them to the stage. Returns
/// false without touching anything when the combined stage is invalid.
fn commit_loaded_images(
    core: &mut EditorCore,
    staged: &mut Vec<UserImageInput>,
    loaded: Vec<UserImageInput>,
    outcome: &mut PasteOutcome,
) -> bool {
    let count = loaded.len();
    let mut combined = staged.clone();
    combined.extend(loaded);
    if wf_types::message::validate_user_images(&combined).is_err() {
        return false;
    }
    let base = staged.len();
    for offset in 0..count {
        core.insert_placeholder(&format!("[Image {}]", base + offset + 1));
    }
    outcome
        .image_labels
        .extend((0..count).map(|offset| format!("[Image {}]", base + offset + 1)));
    *staged = combined;
    outcome.notices.push(format!(
        "staged {count} image{} ({} total, sent with the next turn)",
        if count == 1 { "" } else { "s" },
        staged.len()
    ));
    true
}

/// Paste-flow entry: a body that is solely stageable image paths
/// stages them; anything else inserts as text (collapsing when large).
/// A failed stage falls back to plain text insertion.
fn paste_into(
    core: &mut EditorCore,
    text: &str,
    staged: &mut Vec<UserImageInput>,
    staged_detail: Option<ImageDetail>,
    outcome: &mut PasteOutcome,
) {
    let normalized = wf_cli_shared::paste_paths::sanitize_pasted_text(text);
    if let Some(specs) = wf_cli_shared::paste_paths::paste_image_specs(&normalized) {
        if let Ok(loaded) = wf_cli_shared::turn::load_user_image_specs(&specs, staged_detail) {
            if commit_loaded_images(core, staged, loaded, outcome) {
                return;
            }
        }
    }
    core.insert_paste(&normalized);
}

/// A host clipboard read in flight, with the prompt-line snapshot it
/// started from. Completion is discarded when the line changed meanwhile.
struct PendingRead {
    snapshot: String,
    rx: tokio::sync::oneshot::Receiver<Result<tui_terminal::clipboard::ClipboardRead, String>>,
}

/// Arm one asynchronous host clipboard read on a blocking worker. A
/// second request while one is in flight is refused with a notice.
fn start_clipboard_read(
    core: &EditorCore,
    pending: &mut Option<PendingRead>,
    outcome: &mut PasteOutcome,
) {
    if pending.is_some() {
        outcome
            .notices
            .push("clipboard read already in progress".to_string());
        return;
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let result = tokio::task::spawn_blocking(tui_terminal::clipboard::read_clipboard)
            .await
            .unwrap_or_else(|_| Err("clipboard read task failed".to_string()));
        let _ = tx.send(result);
    });
    *pending = Some(PendingRead {
        snapshot: core.line(),
        rx,
    });
}

/// Land one clipboard read: image bytes stage as a PNG attachment,
/// text re-enters the ordinary paste flow. Results surface as notices
/// the session prints after the prompt ends.
fn apply_clipboard_result(
    core: &mut EditorCore,
    staged: &mut Vec<UserImageInput>,
    staged_detail: Option<ImageDetail>,
    outcome: &mut PasteOutcome,
    result: Result<tui_terminal::clipboard::ClipboardRead, String>,
) {
    use tui_terminal::clipboard::ClipboardRead;
    match result {
        Ok(ClipboardRead::Image(bytes)) => {
            let mut input = UserImageInput::inline(
                base64::engine::general_purpose::STANDARD.encode(&bytes),
                "image/png",
            );
            input.detail = staged_detail;
            if !commit_loaded_images(core, staged, vec![input], outcome) {
                outcome
                    .notices
                    .push("cannot stage clipboard image: stage limit reached".to_string());
            }
        }
        Ok(ClipboardRead::Text(text)) => paste_into(core, &text, staged, staged_detail, outcome),
        Ok(ClipboardRead::Empty) => outcome.notices.push("clipboard is empty".to_string()),
        Err(err) => outcome
            .notices
            .push(format!("clipboard read failed: {err}")),
    }
}

/// Write text to the host clipboard: local tools first, OSC 52 to the
/// prompt stream as fallback. The verdict surfaces as a notice.
fn copy_out(text: &str, out: &mut impl Write, outcome: &mut PasteOutcome) {
    let Some(clean) = tui_terminal::terminal::sanitize_copy_text(text) else {
        outcome.notices.push("nothing to copy".to_string());
        return;
    };
    if tui_terminal::clipboard::try_external_clipboard(&clean) {
        outcome
            .notices
            .push(format!("copied {} chars", clean.chars().count()));
        return;
    }
    let seq = tui_terminal::clipboard::osc52_sequence(&clean, tui_terminal::clipboard::in_tmux());
    match out.write_all(seq.as_bytes()).and_then(|_| out.flush()) {
        Ok(()) => outcome
            .notices
            .push(format!("copied {} chars", clean.chars().count())),
        Err(err) => outcome.notices.push(format!("copy failed: {err}")),
    }
}

/// Write the prompt buffer, wrapping any selection in reverse video.
fn write_buffer(out: &mut impl Write, core: &EditorCore) {
    let buffer: String = core.buffer().iter().collect();
    match core.selection_range() {
        None => {
            let _ = out.write_all(buffer.as_bytes());
        }
        Some((start, end)) => {
            let chars: Vec<char> = buffer.chars().collect();
            let before: String = chars[..start].iter().collect();
            let selected: String = chars[start..end].iter().collect();
            let after: String = chars[end..].iter().collect();
            let _ = out.write_all(before.as_bytes());
            let _ = out.write_all(b"\x1b[7m");
            let _ = out.write_all(selected.as_bytes());
            let _ = out.write_all(b"\x1b[0m");
            let _ = out.write_all(after.as_bytes());
        }
    }
}

/// Restores cooked mode and bracketed paste on drop, including across
/// panics/unwinds.
struct RawGuard {
    active: bool,
    paste: bool,
}

impl Drop for RawGuard {
    fn drop(&mut self) {
        let mut err = io::stderr();
        if self.paste {
            let _ = crossterm::execute!(err, DisableBracketedPaste);
        }
        if self.active {
            let _ = disable_raw_mode();
        }
    }
}

/// Redraw the prompt block: return to the block start, clear down, write
/// prompt plus buffer plus dim ghost, then place the cursor by display
/// width. Unknown widths fall back to the legacy single-row path.
fn redraw(out: &mut impl Write, core: &EditorCore, state: &mut RedrawState) {
    let cols = core.term_cols();
    if cols == 0 {
        redraw_single(out, core);
        state.rows = 1 + usize::from(core.mention_hint().is_some());
        state.cursor_row = 0;
        return;
    }
    let cols = cols as usize;
    let _ = crossterm::queue!(out, Hide);
    if state.rows > 0 {
        if state.cursor_row > 0 {
            let _ = crossterm::queue!(out, MoveUp(state.cursor_row as u16));
        }
        let _ = crossterm::queue!(out, MoveToColumn(0), Clear(ClearType::FromCursorDown));
    } else {
        let _ = crossterm::queue!(out, MoveToColumn(0), Clear(ClearType::UntilNewLine));
    }
    let _ = out.write_all(core.prompt_text().as_bytes());
    write_buffer(out, core);
    if let Some(suffix) = core.suggestion_display_suffix() {
        let _ = crossterm::queue!(out, crossterm::style::SetForegroundColor(Color::DarkGrey));
        let _ = out.write_all(suffix.as_bytes());
        let _ = crossterm::queue!(out, crossterm::style::ResetColor);
    }
    let hint = wf_common::mention::mention_turn_hint(&core.line());
    if let Some(ref hint) = hint {
        let shown = truncate_suggestion_with_limit(hint, cols);
        let _ = crossterm::queue!(out, crossterm::style::SetForegroundColor(Color::DarkGrey));
        let _ = out.write_all(b"\r\n");
        let _ = out.write_all(shown.as_bytes());
        let _ = crossterm::queue!(out, crossterm::style::ResetColor);
    }
    let hint_rows = usize::from(hint.is_some());
    let full_w = core.full_line_width();
    let rows = full_w.max(1).div_ceil(cols);
    let cursor_w = core.width_left_of_cursor();
    let cursor_row = cursor_w / cols;
    let cursor_col = cursor_w % cols;
    if rows + hint_rows > 1 || cursor_row > 0 {
        let end_row = rows - 1 + hint_rows;
        if end_row > cursor_row {
            let _ = crossterm::queue!(out, MoveUp((end_row - cursor_row) as u16));
        }
        let _ = crossterm::queue!(out, MoveToColumn(cursor_col as u16));
    } else {
        let back = core.width_right_of_cursor();
        if back > 0 {
            let _ = crossterm::queue!(out, MoveLeft(back as u16));
        }
    }
    let _ = crossterm::queue!(out, Show);
    let _ = out.flush();
    state.rows = rows.max(1) + hint_rows;
    state.cursor_row = cursor_row;
}

/// Legacy single-row redraw for unknown terminal widths.
fn redraw_single(out: &mut impl Write, core: &EditorCore) {
    let _ = crossterm::queue!(out, Hide, MoveToColumn(0), Clear(ClearType::UntilNewLine));
    let _ = out.write_all(core.prompt_text().as_bytes());
    write_buffer(out, core);
    if let Some(suffix) = core.suggestion_display_suffix() {
        let _ = crossterm::queue!(out, crossterm::style::SetForegroundColor(Color::DarkGrey));
        let _ = out.write_all(suffix.as_bytes());
        let _ = crossterm::queue!(out, crossterm::style::ResetColor);
    }
    let back = core.width_right_of_cursor();
    if let Some(hint) = core.mention_hint() {
        let _ = crossterm::queue!(out, crossterm::style::SetForegroundColor(Color::DarkGrey));
        let _ = out.write_all(b"\r\n");
        let _ = out.write_all(hint.as_bytes());
        let _ = crossterm::queue!(out, crossterm::style::ResetColor);
        let _ = crossterm::queue!(out, MoveUp(1));
    }
    if back > 0 {
        let _ = crossterm::queue!(out, MoveLeft(back as u16));
    }
    let _ = crossterm::queue!(out, Show);
    let _ = out.flush();
}
