//! ANSI tool-output probe: what happens when tool output containing ANSI
//! escape sequences reaches the production transcript path?
//!
//! Production context: tool blocks render server-provided output lines via
//! `HistoryLine::new_role(line, ..)` + `display_lines` (see
//! `interactive/tool_blocks.rs`). No ANSI parser is wired into that path,
//! and no server-side stripping was found during review. An ANSI-aware
//! parser exists in `tui-render` (`ansi.rs`) but is only exercised by
//! examples/tests, not by the production transcript.
//!
//! This probe separates the three questions an operator must answer:
//! 1. Client rendering: synthetic ANSI lines through the *production*
//!    path (new_role -> display_lines -> plain text) vs through
//!    `AnsiParser`. Visible `[31m`-style residue in the production
//!    column confirms the client-side defect.
//! 2. Tool emission: run a local `sh` pipeline that prints escapes while
//!    stdout is a pipe (non-tty), proving tools *can* emit ANSI into
//!    captured output when they force color.
//! 3. Captured emission through the production path, same verdict line.
//!
//! Synthetic/local data only; the `sh` probe reads no files and needs no
//! network or server. Deterministic apart from `sh` availability.
//!
//! Run with:
//! ```sh
//! cargo run -p wf-cli-demo --example tui_ansi_tool_output_probe
//! ```

use std::process::Command;

use wf_tui::ansi::{plain_text, AnsiParser};
use wf_tui::transcript::{lines_to_string, HistoryLine, Role};

const WIDTH: u16 = 80;

/// Renders one output line exactly like the production tool-block path
/// (per-line `HistoryLine::new_role`, then plain-text extraction).
fn production_render(line: &str) -> String {
    let history = HistoryLine::new_role(line.to_string(), Role::Default);
    lines_to_string(&history.display_lines(WIDTH))
}

/// Renders one output line through the existing ANSI parser, then the
/// same history-line path, as the "fixed" reference column.
fn parsed_render(line: &str) -> String {
    let clean = plain_text(&AnsiParser::new().parse(line.as_bytes()));
    let history = HistoryLine::new_role(clean, Role::Default);
    lines_to_string(&history.display_lines(WIDTH))
}

fn show_pair(title: &str, input: &str) {
    let production = production_render(input);
    let parsed = parsed_render(input);
    let residue = production.contains("[31m")
        || production.contains("[1;")
        || production.contains("[0m")
        || production.contains("[38;");
    println!("--- {title}");
    println!("  input bytes (escaped): {input:?}");
    println!("  production path        : {production:?}");
    println!("  ansi-parsed path       : {parsed:?}");
    println!(
        "  verdict                : {}",
        if residue {
            "escape residue visible in production path"
        } else if production == parsed {
            "production path clean for this sample"
        } else {
            "production path differs from parsed path (inspect above)"
        }
    );
}

fn captured_probe() {
    // A tool that forces color even when its stdout is a pipe: this is
    // the shape of output a sandbox captures from `cargo --color=always`,
    // `git -c color.*=always`, and many test runners with forced color.
    let output = Command::new("sh")
        .args([
            "-c",
            "printf '\\033[1;31mFAIL\\033[0m src/main.rs:42 \\033[38;5;208mwarning\\033[0m done\\n'",
        ])
        .output();
    match output {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            println!("--- captured pipe probe (sh, stdout=pipe)");
            println!("  captured bytes (escaped): {text:?}");
            println!(
                "  ESC present in captured output: {}",
                text.contains('\u{1b}')
            );
            for line in text.lines() {
                show_pair("captured line via production path", line);
            }
        }
        Err(err) => {
            println!("--- captured pipe probe unavailable: {err} (no sh found)");
        }
    }
}

fn main() {
    println!("ansi tool-output probe (synthetic + local sh capture)");
    println!("width: {WIDTH}");

    show_pair(
        "git status --color style",
        "\u{1b}[38;5;9mmodified:\u{1b}[0m \u{1b}[1mcrates/app/tui/\u{1b}[0m\u{1b}[38;5;208mnew.rs\u{1b}[0m",
    );
    show_pair(
        "cargo test style",
        "\u{1b}[1;32mok\u{1b}[0m \u{1b}[38;2;100;200;50mtruecol\u{1b}[0m tail",
    );
    show_pair("plain line (control)", "no escapes here, just text");

    captured_probe();
}
