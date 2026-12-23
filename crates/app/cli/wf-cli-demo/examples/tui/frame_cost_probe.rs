//! Frame-cost probe: measures the per-frame layout work the production
//! draw paths perform repeatedly, so the performance-magnitude question
//! (TUI-029) can be settled with numbers instead of estimates.
//!
//! Production call shapes being measured (counts per frame, from the
//! current draw code):
//! - Streaming tail: the tail is laid out by `estimated_total_rows`
//!   (snapshot path), again by `estimated_text_width`, again by
//!   `streaming_lines_at`, and a fourth time on the scrollbar-toggle
//!   second pass — i.e. 2–4 full `display_lines_at` of the tail per
//!   frame, each re-parsing Markdown. Compared against one layout.
//! - History overlay: every draw reflows *all* loaded lines at the
//!   window width, and reflows again at width−1 when the scrollbar
//!   shows. Compared against the cached-prep single layout.
//! - Oversize retention: `retain_oversize` clones the entire laid-out
//!   row vector into a cache that exposes no read API. Timed as a plain
//!   clone of the same shape.
//!
//! The existing `tui_bench` example already covers prep-cache steady
//! append and Markdown steady rows; this probe covers only the repeated
//! work above. Synthetic data only; stdout report, no terminal needed.
//!
//! Run with:
//! ```sh
//! cargo run -p wf-cli-demo --example tui_frame_cost_probe
//! ```
//! The plain `cargo run` profile is unoptimized and inflates every
//! number below by roughly an order of magnitude; use `--release` when
//! comparing against the 50ms budget.
//!
//! Compare the per-frame microseconds against the production 50ms frame
//! budget (`record_prod_budget`): totals far below budget mean the
//! repeated work is a non-issue at these sizes; totals approaching it
//! on a slow machine confirm the need for the caching work in the plan.

use std::time::Instant;

use ratatui::text::Line;

use wf_tui::markdown::styled::render_styled_lines;
use wf_tui::transcript::{HistoryLine, LineState, Role};

const WIDTH: u16 = 80;
const FRAMES: usize = 60;
const TAIL_PARAGRAPHS: usize = 60;
const HISTORY_LINES: usize = 2_000;

/// One streaming tail shaped like a long Markdown answer in flight.
fn tail_source() -> String {
    (0..TAIL_PARAGRAPHS)
        .map(|i| {
            format!(
                "Paragraph {i} with **bold** claims, `code`, and enough prose \
                 to wrap onto the next display row at eighty columns wide."
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn time_us<F: FnMut() -> usize>(frames: usize, mut step: F) -> (u128, usize) {
    let start = Instant::now();
    let mut total = 0usize;
    for _ in 0..frames {
        total += step();
    }
    (start.elapsed().as_micros(), total)
}

fn report(label: &str, frames: usize, total_us: u128, work: usize) {
    println!(
        "{label:<58} {frames} frames in {total_us:>8}us ({:>9.2}us/frame, work={work})",
        total_us as f64 / frames as f64,
    );
}

fn main() {
    println!("frame cost probe (synthetic, production call counts)");
    if cfg!(debug_assertions) {
        println!("NOTE: dev profile (unoptimized) — rerun with --release for budget comparison");
    }
    println!("width: {WIDTH}, frames per measurement: {FRAMES}");

    // --- Streaming tail: Markdown re-parse per layout -------------------
    let tail = tail_source();
    let (us, work) = time_us(FRAMES, || render_styled_lines(&tail, WIDTH).len());
    report("tail markdown layout x1 per frame", FRAMES, us, work);
    let (us, work) = time_us(FRAMES, || {
        // Production shape: estimate + snapshot estimate + actual draw.
        render_styled_lines(&tail, WIDTH).len()
            + render_styled_lines(&tail, WIDTH).len()
            + render_styled_lines(&tail, WIDTH).len()
    });
    report(
        "tail markdown layout x3 per frame (production)",
        FRAMES,
        us,
        work,
    );

    // --- History overlay: full reflow every draw ------------------------
    let history: Vec<HistoryLine> = (0..HISTORY_LINES)
        .map(|i| {
            HistoryLine::new_with_role(
                format!(
                    "history row {i} with enough words to require reflowing at this width \\\n                     and then some more prose so the line wraps onto a second display row"
                ),
                LineState::Committed,
                Role::Default,
            )
        })
        .collect();
    let (us, work) = time_us(FRAMES, || {
        history
            .iter()
            .map(|line| line.display_lines(WIDTH).len())
            .sum()
    });
    report(
        &format!("history overlay reflow all {HISTORY_LINES} lines x1"),
        FRAMES,
        us,
        work,
    );
    let (us, work) = time_us(FRAMES, || {
        // Production shape with scrollbar: full width, then width-1.
        let wide: usize = history
            .iter()
            .map(|line| line.display_lines(WIDTH).len())
            .sum();
        let narrow: usize = history
            .iter()
            .map(|line| line.display_lines(WIDTH - 1).len())
            .sum();
        wide + narrow
    });
    report(
        &format!("history overlay reflow x2 (scrollbar narrowed)"),
        FRAMES,
        us,
        work,
    );

    // --- Oversize retention clone ---------------------------------------
    let laid_out: Vec<Line<'static>> = history
        .iter()
        .flat_map(|line| line.display_lines(WIDTH))
        .collect();
    let (us, work) = time_us(FRAMES, || {
        let cloned = laid_out.clone();
        cloned.len()
    });
    report(
        &format!(
            "oversize retain clone ({} rows, write-only cache)",
            laid_out.len()
        ),
        FRAMES,
        us,
        work,
    );

    println!();
    println!("reference: production frame budget is 50ms (50,000us) per frame");
    println!("verdict rule: sum the per-frame production-shape costs at your history/tail");
    println!("sizes; a large fraction of 50,000us confirms TUI-029 magnitude,");
    println!("small fractions mean the repeated work is not worth optimizing first.");
}
