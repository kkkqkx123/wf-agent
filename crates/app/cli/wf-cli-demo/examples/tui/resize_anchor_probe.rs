//! Resize reading-anchor probe: does a numeric `view_scroll` keep pointing
//! at the same logical line when the terminal width changes?
//!
//! Production context (follow-up risk "resize reading anchor"): the
//! interactive draw path stores `view_scroll` in *display rows* and, on a
//! width change, only clamps it to the new maximum (`interactive/render.rs`
//! `top_for_tail` usage). Reflow at the new width changes how many display
//! rows each source line occupies, so the same numeric offset can land on
//! a different source line. This probe quantifies that drift with the real
//! `HistoryLine::display_lines` reflow, then shows the compensated value
//! (adjust the offset by the row-count delta above the anchor) for contrast.
//!
//! Synthetic data only; no terminal interaction (stdout report).
//!
//! Run with:
//! ```sh
//! cargo run -p wf-cli-demo --example tui_resize_anchor_probe
//! ```
//!
//! Reading the verdict: if the "anchored source line" differs between the
//! 80-col and 40-col layouts under the production clamp-only rule, the
//! drift is confirmed; the compensated column shows the offset that would
//! have kept the anchor.

use wf_tui::transcript::{HistoryLine, LineState, Role};

const SOURCE_LINES: usize = 240;
const VIEWPORT_ROWS: usize = 10;
const VIEW_SCROLL: usize = 30;
const WIDTH_BEFORE: u16 = 80;
const WIDTH_AFTER: u16 = 40;

/// Flattened layout at `width`: per display row, the source line index.
fn layout_at(lines: &[HistoryLine], width: u16) -> Vec<usize> {
    let mut rows = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let count = line.display_lines(width).len();
        rows.extend(std::iter::repeat(index).take(count));
    }
    rows
}

/// Production window top (`scrollbar::top_for_tail` formula).
fn top_for_tail(total: usize, viewport: usize, rows_above_tail: usize) -> usize {
    let max = total.saturating_sub(viewport);
    max.saturating_sub(rows_above_tail.min(max))
}

/// Display-row index of the first display row of `source` in `layout`.
fn first_row_of(layout: &[usize], source: usize) -> usize {
    layout
        .iter()
        .position(|&s| s == source)
        .expect("source line present in layout")
}

fn main() {
    let lines: Vec<HistoryLine> = (0..SOURCE_LINES)
        .map(|i| {
            HistoryLine::new_with_role(
                format!("S{i:03} alpha beta gamma delta epsilon zeta eta theta iota kappa lambda"),
                LineState::Committed,
                Role::Default,
            )
        })
        .collect();

    let before = layout_at(&lines, WIDTH_BEFORE);
    let after = layout_at(&lines, WIDTH_AFTER);

    let top_before = top_for_tail(before.len(), VIEWPORT_ROWS, VIEW_SCROLL);
    let anchor_source = before[top_before];

    // Production rule on resize: same numeric offset, clamped only.
    let top_after_clamped = top_for_tail(after.len(), VIEWPORT_ROWS, VIEW_SCROLL);
    let drifted_source = after[top_after_clamped];

    // Compensated rule: keep the same source line at the viewport top by
    // moving the offset by the row delta above the anchor.
    let anchor_row_after = first_row_of(&after, anchor_source);
    let max_after = after.len().saturating_sub(VIEWPORT_ROWS);
    let compensated_scroll = max_after.saturating_sub(anchor_row_after);
    let top_after_compensated = top_for_tail(after.len(), VIEWPORT_ROWS, compensated_scroll);

    println!("resize anchor probe (synthetic, deterministic)");
    println!(
        "source lines: {SOURCE_LINES}, viewport rows: {VIEWPORT_ROWS}, view_scroll: {VIEW_SCROLL}"
    );
    println!(
        "width {WIDTH_BEFORE}: total display rows {}, window top row {}, anchored source line S{anchor_source:03}",
        before.len(),
        top_before,
    );
    println!(
        "width {WIDTH_AFTER}: total display rows {}, window top row {} (clamp-only), top source line S{drifted_source:03}",
        after.len(),
        top_after_clamped,
    );
    println!(
        "width {WIDTH_AFTER} compensated: view_scroll {}, window top row {}, top source line S{:03}",
        compensated_scroll,
        top_after_compensated,
        after[top_after_compensated],
    );
    if drifted_source == anchor_source {
        println!("verdict: anchor preserved under clamp-only rule (no drift observed)");
    } else {
        println!(
            "verdict: DRIFT confirmed — clamp-only resize moves the viewport top \
             from S{anchor_source:03} to S{drifted_source:03} ({} source lines away)",
            drifted_source.abs_diff(anchor_source)
        );
    }
}
