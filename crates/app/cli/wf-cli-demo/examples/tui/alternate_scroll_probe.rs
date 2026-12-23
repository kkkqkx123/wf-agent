//! Alternate-scroll (DEC 1007) probe: where does the mouse wheel go when
//! the terminal sends it as cursor keys?
//!
//! Production context: every perf tier enables alternate scroll and
//! leaves mouse capture off by default (`tui-core/src/perf.rs`). In a
//! DEC-1007 terminal the wheel then arrives as ordinary Up/Down *key*
//! events, indistinguishable from the arrow keys. The chat composer
//! consumes Up/Down for cursor motion and, at the buffer edge,
//! history browsing (`interactive/keys.rs` `move_composer_up`), so
//! wheel scrolling can rewrite the draft instead of scrolling the
//! transcript. A first wheel-Up with a mid-draft cursor only jumps
//! home; a second one browses into history.
//! Whether a given terminal honors DEC 1007 (and with what modifiers)
//! can only be settled on a real terminal — hence this interactive probe.
//!
//! The probe runs a miniature of the production composer path with the
//! real `Composer` type: typing edits the draft, Up/Down apply the
//! production two-stage condition (cursor motion/home/end first,
//! whole-buffer history browsing at the edge), and every received
//! event is logged with its
//! classification. The full composer key set is wired to the real
//! methods (Left/Right/Home/End/Delete included) so cursor placement
//! experiments are possible: type, moveLeft/Home, then Delete removes
//! the unit at the cursor exactly like production. Controls:
//! - type to edit the draft; Up/Down arrows exercise the same path
//! - Left/Right/Home/End/Delete/Backspace call the real Composer methods
//! - Alt+a toggles DEC 1007 alternate scroll on/off
//! - Alt+m toggles mouse capture on/off (with capture on, the wheel
//!   arrives as Mouse events instead of keys on most terminals)
//! - Ctrl+q quits (terminal state restored on exit)
//!
//! Synthetic draft/history only; no server involved. Mouse capture and
//! alternate scroll both start in the production default state
//! (alternate scroll on, capture off), matching `TuiPerfPolicy`.
//!
//! Run with:
//! ```sh
//! cargo run -p wf-cli-demo --example tui_alternate_scroll_probe
//! ```
//!
//! Verdict rule: with mouse capture off, scrolling the wheel — if it
//! logs as Up/Down keys and the composer draft changes into history
//! entries — confirms the wheel-rewrites-draft behavior on this
//! terminal. If the wheel logs nothing, the terminal ignores DEC 1007;
//! if it logs Mouse events only after Alt+m, capture mode is the
//! deciding factor. Record terminal name/version with the result.

use std::io::{self, Write};

use crossterm::cursor::{Hide, Show};
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;
use ratatui::Terminal;

use wf_tui::composer::Composer;

/// DEC 1007 set/reset sequences (alternate scroll).
const ALT_SCROLL_ON: &str = "\x1b[?1007h";
const ALT_SCROLL_OFF: &str = "\x1b[?1007l";

const MAX_LOG: usize = 40;

struct Probe {
    composer: Composer,
    log: Vec<String>,
    alt_scroll: bool,
    mouse_capture: bool,
    /// Last frame width, feeds the production Up/Down condition.
    last_width: u16,
}

impl Probe {
    fn new() -> Self {
        let mut composer = Composer::new();
        // Oldest first, matching how replay seeds the real composer.
        composer.seed_older(vec![
            "earlier prompt about refactoring".to_string(),
            "earlier prompt about debugging".to_string(),
            "most recent prompt".to_string(),
        ]);
        Self {
            composer,
            log: Vec::new(),
            alt_scroll: true,
            mouse_capture: false,
            last_width: 80,
        }
    }

    fn push_log(&mut self, entry: String) {
        self.log.push(entry);
        if self.log.len() > MAX_LOG {
            self.log.remove(0);
        }
    }

    /// Production `move_composer_up` semantics (`interactive/keys.rs`):
    /// cursor up until the first visual row; there, browsing starts
    /// directly only when already browsing, empty, or at buffer start,
    /// otherwise the first press only jumps home. Returns the outcome
    /// wording for the log.
    fn apply_up(&mut self) -> &'static str {
        let width = self.last_width.max(1);
        if !self.composer.is_on_first_visual_row(width) {
            self.composer.move_up(width);
            return "Up -> cursor move_up";
        }
        if self.composer.browsing() || self.composer.is_empty() || self.composer.is_at_start() {
            self.composer.history_prev();
            "Up -> history_prev (whole draft replaced from history)"
        } else {
            self.composer.home();
            "Up -> home (first press only jumps to start)"
        }
    }

    fn apply_down(&mut self) -> &'static str {
        let width = self.last_width.max(1);
        if !self.composer.is_on_last_visual_row(width) {
            self.composer.move_down(width);
            return "Down -> cursor move_down";
        }
        if self.composer.browsing() || self.composer.is_empty() || self.composer.is_at_end() {
            self.composer.history_next();
            "Down -> history_next"
        } else {
            self.composer.end();
            "Down -> end (first press only jumps to end)"
        }
    }
}

fn write_escape(seq: &str) -> io::Result<()> {
    let mut stdout = io::stdout();
    stdout.write_all(seq.as_bytes())?;
    stdout.flush()
}

fn draw(frame: &mut Frame, probe: &Probe) {
    let area = frame.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(6),
            Constraint::Length(5),
        ])
        .split(area);

    let state_line = Line::from(vec![
        Span::styled(
            format!(
                "DEC1007 alternate-scroll: {}   mouse capture: {}   ",
                if probe.alt_scroll { "ON" } else { "OFF" },
                if probe.mouse_capture { "ON" } else { "OFF" },
            ),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw("Alt+a toggle scroll, Alt+m toggle capture, Ctrl+q quit"),
    ]);
    frame.render_widget(
        Paragraph::new(state_line).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Alternate Scroll Probe "),
        ),
        chunks[0],
    );

    let mut log_lines: Vec<Line<'static>> = vec![Line::from(Span::styled(
        " Scroll the wheel and watch: keys mean DEC1007, Mouse means capture. Type to edit the draft, Up/Down arrows reuse the production history path.",
        Style::default().fg(Color::DarkGray),
    ))];
    for entry in probe.log.iter().rev() {
        log_lines.push(Line::from(format!(" {entry}")));
    }
    frame.render_widget(
        Paragraph::new(log_lines)
            .block(Block::default().borders(Borders::ALL).title(" Event log ")),
        chunks[1],
    );

    let draft = probe.composer.content();
    let draft_lines = vec![
        Line::from(vec![
            Span::styled("> ", Style::default().fg(Color::Cyan)),
            Span::raw(draft.to_string()),
        ]),
        Line::from(Span::styled(
            format!(
                "Composer draft (real wf-tui Composer; history seeded with 3 entries; cursor byte {})",
                probe.composer.cursor()
            ),
            Style::default().fg(Color::DarkGray),
        )),
    ];
    frame.render_widget(
        Paragraph::new(draft_lines)
            .block(Block::default().borders(Borders::ALL).title(" Composer ")),
        chunks[2],
    );
}

fn draw_with_width(frame: &mut Frame, probe: &mut Probe) {
    probe.last_width = frame.area().width.max(1);
    draw(frame, probe);
}

fn run(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, probe: &mut Probe) -> io::Result<()> {
    loop {
        terminal.draw(|frame| draw_with_width(frame, probe))?;

        if !event::poll(std::time::Duration::from_millis(100))? {
            continue;
        }
        match event::read()? {
            Event::Key(key) => {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                let alt = key.modifiers.contains(KeyModifiers::ALT);

                // Toggles first: Alt+a / Alt+m, Ctrl+q quits.
                if alt && !ctrl && key.code == KeyCode::Char('a') {
                    probe.alt_scroll = !probe.alt_scroll;
                    let seq = if probe.alt_scroll {
                        ALT_SCROLL_ON
                    } else {
                        ALT_SCROLL_OFF
                    };
                    write_escape(seq)?;
                    probe.push_log(format!(
                        "Alt+a -> alternate scroll {}",
                        if probe.alt_scroll { "ON" } else { "OFF" }
                    ));
                    continue;
                }
                if alt && !ctrl && key.code == KeyCode::Char('m') {
                    probe.mouse_capture = !probe.mouse_capture;
                    if probe.mouse_capture {
                        crossterm::execute!(io::stdout(), EnableMouseCapture)?;
                    } else {
                        crossterm::execute!(io::stdout(), DisableMouseCapture)?;
                    }
                    probe.push_log(format!(
                        "Alt+m -> mouse capture {}",
                        if probe.mouse_capture { "ON" } else { "OFF" }
                    ));
                    continue;
                }
                if ctrl && key.code == KeyCode::Char('q') {
                    break;
                }

                match key.code {
                    KeyCode::Up => {
                        let outcome = probe.apply_up();
                        probe.push_log(format!(
                            "KEY Up mods={:?} -> {outcome}; draft={:?} cursor={}",
                            key.modifiers,
                            probe.composer.content(),
                            probe.composer.cursor()
                        ));
                    }
                    KeyCode::Down => {
                        let outcome = probe.apply_down();
                        probe.push_log(format!(
                            "KEY Down mods={:?} -> {outcome}; draft={:?} cursor={}",
                            key.modifiers,
                            probe.composer.content(),
                            probe.composer.cursor()
                        ));
                    }
                    KeyCode::Backspace => {
                        probe.composer.backspace();
                        probe.push_log(format!(
                            "KEY Backspace -> draft={:?} cursor={}",
                            probe.composer.content(),
                            probe.composer.cursor()
                        ));
                    }
                    KeyCode::Delete => {
                        // Production wires plain Delete to delete_forward:
                        // removes the grapheme/semantic unit at the cursor.
                        // At end of buffer it is a correct no-op.
                        probe.composer.delete_forward();
                        probe.push_log(format!(
                            "KEY Delete -> delete_forward; draft={:?} cursor={}",
                            probe.composer.content(),
                            probe.composer.cursor()
                        ));
                    }
                    KeyCode::Left => {
                        probe.composer.move_left();
                        probe.push_log(format!("KEY Left -> cursor={}", probe.composer.cursor()));
                    }
                    KeyCode::Right => {
                        probe.composer.move_right();
                        probe.push_log(format!("KEY Right -> cursor={}", probe.composer.cursor()));
                    }
                    KeyCode::Home => {
                        probe.composer.home();
                        probe.push_log(format!("KEY Home -> cursor={}", probe.composer.cursor()));
                    }
                    KeyCode::End => {
                        probe.composer.end();
                        probe.push_log(format!("KEY End -> cursor={}", probe.composer.cursor()));
                    }
                    KeyCode::Char(c) if !ctrl && !alt => {
                        let mut text = String::new();
                        text.push(c);
                        probe.composer.insert_text(&text);
                    }
                    other => {
                        probe.push_log(format!("KEY {other:?} mods={:?}", key.modifiers));
                    }
                }
            }
            Event::Mouse(mouse) => {
                probe.push_log(format!(
                    "MOUSE {:?} at ({},{})",
                    mouse.kind, mouse.column, mouse.row
                ));
            }
            Event::Resize(_, _) => {
                probe.push_log("RESIZE (terminal redraw follows)".to_string());
            }
            _ => {}
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    crossterm::execute!(stdout, EnterAlternateScreen, Hide)?;
    // Production defaults: alternate scroll on, mouse capture off.
    write_escape(ALT_SCROLL_ON)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let mut probe = Probe::new();

    let result = run(&mut terminal, &mut probe);

    // Restore in all paths: capture, alternate scroll, screen, cursor, raw.
    drop(terminal);
    let _ = crossterm::execute!(io::stdout(), DisableMouseCapture);
    let _ = write_escape(ALT_SCROLL_OFF);
    let mut stdout = io::stdout();
    crossterm::execute!(stdout, Show, LeaveAlternateScreen)?;
    disable_raw_mode()?;

    result
}
