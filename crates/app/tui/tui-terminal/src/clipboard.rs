//! Clipboard backend with local-tool priority and OSC 52 fallback.
//!
//! The emission order is deliberate: a local clipboard tool either succeeds
//! or fails loudly, while writing an OSC 52 sequence to stdout always
//! "succeeds" whether or not any terminal acts on it. Preferring OSC 52
//! would silently drop the copy on the many terminals that ignore it, with
//! no failure to fall back from.
//!
//! When both X11 and Wayland displays are reachable the X11 tools are tried
//! first: owning a Wayland selection needs an input serial (hence keyboard
//! focus and a mapped surface) unless the compositor implements
//! `wlr-data-control`, so the Wayland path flashes a visible entry on
//! desktops without it while the X11 bridge propagates invisibly.
//!
//! The choice pins via [`set_clipboard_mode`] or the
//! `TUI_PANEL_SELECT_CLIPBOARD` environment variable (`auto`, `x11`,
//! `wayland`, `osc52`, `none`). Test suites must disable the backend: any
//! exercised copy path would otherwise overwrite the developer clipboard
//! and leak helper processes.

use std::io::Write;
use std::sync::atomic::{AtomicU8, Ordering};

/// Pin the clipboard backend, overriding environment detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardMode {
    /// Try local tools first, fall back to OSC 52.
    Auto,
    /// Only X11 tools (`xclip`, `xsel`).
    X11,
    /// Only Wayland tools (`wl-copy`).
    Wayland,
    /// Only the OSC 52 escape sequence.
    Osc52,
    /// Never write anywhere.
    None,
}

/// The channel one clipboard write actually landed on. Success notices
/// name it so truncated terminal payloads and remote miswrites are
/// diagnosable from the notice alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardChannel {
    /// A local clipboard tool accepted the payload.
    External,
    /// The OSC 52 escape sequence carried the payload.
    Terminal,
}

impl ClipboardChannel {
    /// User-facing channel name for success notices.
    pub fn label(self) -> &'static str {
        match self {
            ClipboardChannel::External => "external clipboard",
            ClipboardChannel::Terminal => "terminal clipboard",
        }
    }
}

/// The single channel decision for one write. `None` mode writes
/// nowhere; `Osc52` mode is terminal-only behind the terminal policy;
/// `Auto` and the pinned external modes try local tools first and fall
/// back to the terminal channel, which still requires the terminal
/// policy. Callers attempt the external write only for external-first
/// modes and pass its outcome in; correctness never depends on entry
/// prechecks elsewhere.
pub fn resolve_channel(
    mode: ClipboardMode,
    external_written: bool,
    terminal_allowed: bool,
) -> Option<ClipboardChannel> {
    match mode {
        ClipboardMode::None => None,
        ClipboardMode::Osc52 => terminal_allowed.then_some(ClipboardChannel::Terminal),
        ClipboardMode::Auto | ClipboardMode::X11 | ClipboardMode::Wayland => {
            if external_written {
                Some(ClipboardChannel::External)
            } else {
                terminal_allowed.then_some(ClipboardChannel::Terminal)
            }
        }
    }
}

impl ClipboardMode {
    /// Parse an environment or configuration value. Returns `None` for
    /// unknown input so callers fall back to [`ClipboardMode::Auto`] instead
    /// of silently disabling the copy on a typo.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(ClipboardMode::Auto),
            "x11" | "xclip" | "xsel" => Some(ClipboardMode::X11),
            "wayland" | "wl-copy" | "wl" => Some(ClipboardMode::Wayland),
            "osc52" | "osc" | "terminal" => Some(ClipboardMode::Osc52),
            "none" | "off" | "disabled" | "0" => Some(ClipboardMode::None),
            _ => None,
        }
    }
}

/// Environment variable pinning the backend.
pub const CLIPBOARD_ENV: &str = "TUI_PANEL_SELECT_CLIPBOARD";

/// Process-wide override: 0 follows the environment, 1..=5 pin a mode.
static MODE_OVERRIDE: AtomicU8 = AtomicU8::new(0);

fn mode_to_code(mode: ClipboardMode) -> u8 {
    match mode {
        ClipboardMode::Auto => 1,
        ClipboardMode::X11 => 2,
        ClipboardMode::Wayland => 3,
        ClipboardMode::Osc52 => 4,
        ClipboardMode::None => 5,
    }
}

fn code_to_mode(code: u8) -> Option<ClipboardMode> {
    match code {
        1 => Some(ClipboardMode::Auto),
        2 => Some(ClipboardMode::X11),
        3 => Some(ClipboardMode::Wayland),
        4 => Some(ClipboardMode::Osc52),
        5 => Some(ClipboardMode::None),
        _ => None,
    }
}

/// Pin the clipboard backend for this process.
pub fn set_clipboard_mode(mode: ClipboardMode) {
    MODE_OVERRIDE.store(mode_to_code(mode), Ordering::SeqCst);
}

/// Resolve the active backend: process override first, then the
/// environment, defaulting to [`ClipboardMode::Auto`].
pub fn clipboard_mode() -> ClipboardMode {
    if let Some(mode) = code_to_mode(MODE_OVERRIDE.load(Ordering::SeqCst)) {
        return mode;
    }
    std::env::var(CLIPBOARD_ENV)
        .ok()
        .and_then(|value| ClipboardMode::parse(&value))
        .unwrap_or(ClipboardMode::Auto)
}

/// OSC 52 sequence for `text`. Inside tmux the sequence is wrapped in a
/// pass-through so the multiplexer forwards it to the outer terminal.
pub fn osc52_sequence(text: &str, in_tmux: bool) -> String {
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    let inner = format!("\x1b]52;c;{encoded}\x07");
    if in_tmux {
        let escaped = inner.replace('\x1b', "\x1b\x1b");
        format!("\x1bPtmux;{escaped}\x1b\\")
    } else {
        inner
    }
}

/// Whether stdout is wrapped by tmux.
pub fn in_tmux() -> bool {
    std::env::var("TMUX").is_ok()
}

/// Local clipboard tool candidates for the current environment. Each entry
/// is the binary plus its fixed arguments; text travels over stdin.
pub fn clipboard_candidates(
    has_wayland: bool,
    has_x11: bool,
    is_macos: bool,
    mode: ClipboardMode,
) -> Vec<(&'static str, &'static [&'static str])> {
    let want_x11 = has_x11 && matches!(mode, ClipboardMode::Auto | ClipboardMode::X11);
    let want_wayland = has_wayland && matches!(mode, ClipboardMode::Auto | ClipboardMode::Wayland);
    let mut candidates = Vec::new();
    if want_x11 {
        candidates.push(("xclip", &["-selection", "clipboard"][..]));
        candidates.push(("xsel", &["--clipboard", "--input"][..]));
    }
    if want_wayland {
        candidates.push(("wl-copy", &[][..]));
    }
    if mode != ClipboardMode::Auto {
        return candidates;
    }
    if is_macos {
        candidates.push(("pbcopy", &[][..]));
    }
    candidates.push(("clip.exe", &[][..]));
    candidates
}

fn display_reachable() -> (bool, bool, bool) {
    let has_wayland = std::env::var("WAYLAND_DISPLAY").is_ok();
    let has_x11 = std::env::var("DISPLAY").is_ok();
    (has_wayland, has_x11, cfg!(target_os = "macos"))
}

/// Try the local clipboard tools for `text`. Returns `true` on the first
/// tool that accepts the payload over stdin. Helper processes are reaped on
/// a background thread so forked daemons never linger as zombies.
pub fn try_external_clipboard(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let mode = clipboard_mode();
    if matches!(mode, ClipboardMode::Osc52 | ClipboardMode::None) {
        return false;
    }
    let (has_wayland, has_x11, is_macos) = display_reachable();
    for (binary, args) in clipboard_candidates(has_wayland, has_x11, is_macos, mode) {
        if spawn_clipboard_helper(binary, args, text) {
            return true;
        }
    }
    false
}

/// Content read back from the host clipboard. Image bytes carry whatever
/// image format the helper returned; the caller sniffs the exact MIME from
/// the magic bytes. Text is decoded lossily so an unexpected byte never
/// fails the read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardRead {
    /// Image bytes from an image clipboard.
    Image(Vec<u8>),
    /// Plain text from a text clipboard.
    Text(String),
    /// No readable content: no tool, no display, or an empty clipboard.
    Empty,
}

/// Detect the MIME type of image clipboard bytes from their magic header.
/// Returns `None` for unknown formats so callers reject instead of staging
/// mislabelled bytes.
pub fn image_mime_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

/// Hard upper bound for one clipboard image read, in bytes.
pub const MAX_CLIPBOARD_IMAGE_BYTES: usize = 10 * 1024 * 1024;

/// Per-helper wall-clock budget for a clipboard read.
const READ_TIMEOUT_SECS: u64 = 2;

/// Local read-tool candidates for image and text payloads. The order
/// mirrors the write candidates: X11 tools first, then Wayland. macOS
/// ships no tool that emits clipboard images as bytes, so image reads
/// there have no candidates and report empty rather than faking text.
/// ClipboardMode::Osc52 and ClipboardMode::None never read.
pub fn read_candidates(
    has_wayland: bool,
    has_x11: bool,
    is_macos: bool,
    mode: ClipboardMode,
    image: bool,
) -> Vec<(&'static str, &'static [&'static str])> {
    let mut candidates = Vec::new();
    let want_x11 = has_x11 && matches!(mode, ClipboardMode::Auto | ClipboardMode::X11);
    let want_wayland = has_wayland && matches!(mode, ClipboardMode::Auto | ClipboardMode::Wayland);
    if want_x11 {
        if image {
            candidates.push((
                "xclip",
                &["-selection", "clipboard", "-t", "image/png", "-o"][..],
            ));
        } else {
            candidates.push(("xclip", &["-selection", "clipboard", "-o"][..]));
            candidates.push(("xsel", &["--clipboard", "--output"][..]));
        }
    }
    if want_wayland {
        if image {
            candidates.push(("wl-paste", &["--type", "image/png"][..]));
        } else {
            candidates.push(("wl-paste", &["--no-newline"][..]));
        }
    }
    if matches!(mode, ClipboardMode::Auto) && !image && is_macos {
        candidates.push(("pbpaste", &[][..]));
    }
    candidates
}

/// Read the host clipboard, preferring an image representation.
/// Each helper runs under a wall-clock budget and its output is capped
/// at limit+1 bytes so an oversized payload is detected without being
/// fully buffered. A helper that times out or exits non-zero simply
/// moves the search to the next candidate; `Err` is reserved for a
/// read that produced content beyond the image size limit or where
/// every candidate timed out.
pub fn read_clipboard() -> Result<ClipboardRead, String> {
    let mode = clipboard_mode();
    if matches!(mode, ClipboardMode::Osc52 | ClipboardMode::None) {
        return Ok(ClipboardRead::Empty);
    }
    let (has_wayland, has_x11, is_macos) = display_reachable();
    let mut timed_out = false;
    for (binary, args) in read_candidates(has_wayland, has_x11, is_macos, mode, true) {
        match run_read_helper(binary, args, MAX_CLIPBOARD_IMAGE_BYTES) {
            HelperRead::Output(bytes) if !bytes.is_empty() => {
                if bytes.len() > MAX_CLIPBOARD_IMAGE_BYTES {
                    return Err(format!(
                        "clipboard image exceeds the {MAX_CLIPBOARD_IMAGE_BYTES} byte limit"
                    ));
                }
                return Ok(ClipboardRead::Image(bytes));
            }
            HelperRead::Output(_) | HelperRead::Failed => {}
            HelperRead::TimedOut => timed_out = true,
        }
    }
    // Text reads share the same per-helper bound; plain text pastes are
    // short by nature and anything larger is still delivered up to the
    // cap rather than buffered without limit.
    for (binary, args) in read_candidates(has_wayland, has_x11, is_macos, mode, false) {
        match run_read_helper(binary, args, MAX_CLIPBOARD_IMAGE_BYTES) {
            HelperRead::Output(bytes) if !bytes.is_empty() => {
                return Ok(ClipboardRead::Text(
                    String::from_utf8_lossy(&bytes).into_owned(),
                ));
            }
            HelperRead::Output(_) | HelperRead::Failed => {}
            HelperRead::TimedOut => timed_out = true,
        }
    }
    if timed_out {
        return Err("clipboard read timed out".to_string());
    }
    Ok(ClipboardRead::Empty)
}

enum HelperRead {
    Output(Vec<u8>),
    Failed,
    TimedOut,
}

/// Run one read helper with stdout capped at limit+1 bytes and a
/// wall-clock budget. The reader thread owns the pipe so a large
/// payload cannot deadlock against a full pipe buffer while the
/// parent polls for exit.
fn run_read_helper(binary: &str, args: &[&str], limit: usize) -> HelperRead {
    use std::io::Read;
    use std::process::Stdio;
    let mut command = std::process::Command::new(binary);
    command.args(args);
    command.stdin(Stdio::null());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return HelperRead::Failed,
    };
    let Some(mut stdout) = child.stdout.take() else {
        return HelperRead::Failed;
    };
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout
            .by_ref()
            .take((limit as u64) + 1)
            .read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(READ_TIMEOUT_SECS);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return HelperRead::TimedOut;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(_) => break None,
        }
    };
    let bytes = rx.recv_timeout(std::time::Duration::from_millis(200)).ok();
    let _ = reader.join();
    match (status, bytes) {
        (Some(status), Some(bytes)) if status.success() => HelperRead::Output(bytes),
        _ => HelperRead::Failed,
    }
}

fn spawn_clipboard_helper(binary: &str, args: &[&str], text: &str) -> bool {
    use std::process::Stdio;
    let mut command = std::process::Command::new(binary);
    command.args(args);
    command.stdin(Stdio::piped());
    command.stdout(Stdio::null());
    command.stderr(Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return false,
    };
    let accepted = child
        .stdin
        .as_mut()
        .and_then(|stdin| stdin.write_all(text.as_bytes()).ok())
        .is_some();
    drop(child.stdin.take());
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    accepted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_parsing_covers_aliases_and_rejects_typos() {
        assert_eq!(ClipboardMode::parse("auto"), Some(ClipboardMode::Auto));
        assert_eq!(ClipboardMode::parse(" XCLIP "), Some(ClipboardMode::X11));
        assert_eq!(
            ClipboardMode::parse("wl-copy"),
            Some(ClipboardMode::Wayland)
        );
        assert_eq!(ClipboardMode::parse("osc52"), Some(ClipboardMode::Osc52));
        assert_eq!(ClipboardMode::parse("none"), Some(ClipboardMode::None));
        assert_eq!(ClipboardMode::parse("0"), Some(ClipboardMode::None));
        assert_eq!(ClipboardMode::parse("sometimes"), None);
        assert_eq!(ClipboardMode::parse(""), None);
    }

    #[test]
    fn x11_tools_come_before_wayland_tools() {
        let candidates = clipboard_candidates(true, true, false, ClipboardMode::Auto);
        let names: Vec<&str> = candidates.iter().map(|(binary, _)| *binary).collect();
        let xclip = names
            .iter()
            .position(|name| *name == "xclip")
            .expect("xclip");
        let wl = names
            .iter()
            .position(|name| *name == "wl-copy")
            .expect("wl-copy");
        assert!(xclip < wl, "x11 first: {names:?}");
    }

    #[test]
    fn pinned_modes_narrow_the_candidates() {
        let x11 = clipboard_candidates(true, true, false, ClipboardMode::X11);
        assert!(x11.iter().all(|(binary, _)| *binary != "wl-copy"));
        assert!(!x11.is_empty());
        let wayland = clipboard_candidates(true, true, false, ClipboardMode::Wayland);
        assert_eq!(wayland.len(), 1);
        assert_eq!(wayland[0].0, "wl-copy");
        assert!(clipboard_candidates(true, true, false, ClipboardMode::Osc52).is_empty());
        assert!(clipboard_candidates(true, true, false, ClipboardMode::None).is_empty());
    }

    #[test]
    fn osc52_sequence_wraps_for_tmux_passthrough() {
        let plain = osc52_sequence("hi", false);
        assert!(plain.starts_with("\x1b]52;c;"), "{plain:?}");
        assert!(plain.ends_with('\x07'), "{plain:?}");
        assert!(plain.contains("aGk="), "{plain:?}");
        let wrapped = osc52_sequence("hi", true);
        assert!(wrapped.starts_with("\x1bPtmux;"), "{wrapped:?}");
        assert!(wrapped.ends_with("\x1b\\"), "{wrapped:?}");
    }

    #[test]
    fn read_candidates_narrow_by_mode_and_kind() {
        let image = read_candidates(true, true, false, ClipboardMode::Auto, true);
        let names: Vec<&str> = image.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, vec!["xclip", "wl-paste"]);
        let text = read_candidates(true, true, true, ClipboardMode::Auto, false);
        let names: Vec<&str> = text.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, vec!["xclip", "xsel", "wl-paste", "pbpaste"]);
        // macOS has no image reader: asking for one yields nothing.
        assert!(read_candidates(false, false, true, ClipboardMode::Auto, true).is_empty());
        assert!(read_candidates(true, true, true, ClipboardMode::None, false).is_empty());
        assert!(read_candidates(true, true, true, ClipboardMode::Osc52, true).is_empty());
        let wayland_only = read_candidates(true, true, false, ClipboardMode::Wayland, false);
        assert_eq!(wayland_only, vec![("wl-paste", &["--no-newline"][..])]);
    }

    #[test]
    fn image_mime_type_sniffs_supported_formats_and_rejects_garbage() {
        assert_eq!(
            image_mime_type(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0]),
            Some("image/png")
        );
        assert_eq!(
            image_mime_type(&[0xff, 0xd8, 0xff, 0xe0]),
            Some("image/jpeg")
        );
        assert_eq!(image_mime_type(b"GIF89a..."), Some("image/gif"));
        assert_eq!(
            image_mime_type(b"RIFF\x10\x00\x00\x00WEBP"),
            Some("image/webp")
        );
        assert_eq!(image_mime_type(b"not an image"), None);
    }

    #[test]
    fn resolve_channel_decides_every_mode_bucket() {
        // Disabled mode writes nowhere, whatever the other inputs say.
        assert_eq!(resolve_channel(ClipboardMode::None, true, true), None);
        assert_eq!(resolve_channel(ClipboardMode::None, false, true), None);
        // Terminal-only mode needs the terminal policy and nothing else.
        assert_eq!(
            resolve_channel(ClipboardMode::Osc52, false, true),
            Some(ClipboardChannel::Terminal)
        );
        assert_eq!(resolve_channel(ClipboardMode::Osc52, false, false), None);
        assert_eq!(
            resolve_channel(ClipboardMode::Osc52, true, true),
            Some(ClipboardChannel::Terminal)
        );
        // External-first modes (auto and pinned) prefer local tools and
        // fall back to the terminal channel behind its policy.
        for mode in [
            ClipboardMode::Auto,
            ClipboardMode::X11,
            ClipboardMode::Wayland,
        ] {
            assert_eq!(
                resolve_channel(mode, true, false),
                Some(ClipboardChannel::External),
                "{mode:?}"
            );
            assert_eq!(
                resolve_channel(mode, false, true),
                Some(ClipboardChannel::Terminal),
                "{mode:?}"
            );
            assert_eq!(resolve_channel(mode, false, false), None, "{mode:?}");
        }
        assert_eq!(ClipboardChannel::External.label(), "external clipboard");
        assert_eq!(ClipboardChannel::Terminal.label(), "terminal clipboard");
    }

    #[test]
    fn read_with_mode_none_is_empty_without_touching_tools() {
        set_clipboard_mode(ClipboardMode::None);
        assert_eq!(read_clipboard(), Ok(ClipboardRead::Empty));
        set_clipboard_mode(ClipboardMode::Auto);
    }

    #[test]
    fn process_override_wins_over_environment() {
        set_clipboard_mode(ClipboardMode::None);
        assert_eq!(clipboard_mode(), ClipboardMode::None);
        assert!(!try_external_clipboard("payload"));
        set_clipboard_mode(ClipboardMode::Auto);
        assert_eq!(clipboard_mode(), ClipboardMode::Auto);
    }
}
