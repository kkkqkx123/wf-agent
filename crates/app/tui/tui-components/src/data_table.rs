//! Plain-text aligned table helpers used by management screens.
//!
//! The helpers keep table width calculation deterministic and unit-testable
//! without requiring a ratatui frame. All measurements are terminal
//! display columns (grapheme-cluster widths), never byte or char counts:
//! CJK characters occupy two columns, combining marks zero.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthChar;

/// Terminal display width of `text`: per grapheme cluster, the widest
/// constituent character (so ZWJ emoji sequences and flags count once),
/// summed over clusters.
pub fn display_width(text: &str) -> usize {
    text.graphemes(true)
        .map(|grapheme| {
            grapheme
                .chars()
                .map(|c| UnicodeWidthChar::width(c).unwrap_or(0))
                .max()
                .unwrap_or(0)
        })
        .sum()
}

/// Compute the width of each column from the widest cell in every row.
pub fn column_widths(rows: &[Vec<String>]) -> Vec<usize> {
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    (0..width)
        .map(|column| {
            rows.iter()
                .filter_map(|row| row.get(column))
                .map(|cell| display_width(cell))
                .max()
                .unwrap_or(0)
        })
        .collect()
}

/// Format one row's cells according to precomputed column widths.
pub fn format_row(row: &[String], widths: &[usize]) -> String {
    row.iter()
        .enumerate()
        .map(|(index, cell)| {
            let width = widths.get(index).copied().unwrap_or(0);
            let pad = width.saturating_sub(display_width(cell));
            format!("{cell}{}", " ".repeat(pad))
        })
        .collect::<Vec<_>>()
        .join("  ")
}

/// Render an aligned textual table. The first row is treated as the header.
pub fn format_table(rows: &[Vec<String>]) -> String {
    format_table_within(rows, usize::MAX)
}

/// Render an aligned table that fits `max_width` display columns. When the
/// aligned form would exceed the budget, degrade to a single-column record
/// layout (`Header: value` lines per row) instead of emitting over-wide
/// rows that clip mid-cell.
pub fn format_table_within(rows: &[Vec<String>], max_width: usize) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let widths = column_widths(rows);
    let total: usize = widths.iter().sum::<usize>() + 2 * widths.len().saturating_sub(1);
    if total > max_width && !widths.is_empty() {
        return format_records(rows, max_width);
    }
    let mut out = String::new();
    out.push_str(&format_row(&rows[0], &widths));
    out.push('\n');
    out.push_str(
        &widths
            .iter()
            .map(|width| "-".repeat(*width))
            .collect::<Vec<_>>()
            .join("--"),
    );
    out.push('\n');
    for row in rows.iter().skip(1) {
        out.push_str(&format_row(row, &widths));
        out.push('\n');
    }
    out
}

/// Single-column record layout: one `Header: value` line per cell (wrapped
/// at the budget), a blank line between records.
fn format_records(rows: &[Vec<String>], max_width: usize) -> String {
    let header = &rows[0];
    let mut out = String::new();
    for (index, row) in rows.iter().skip(1).enumerate() {
        if index > 0 {
            out.push('\n');
        }
        for (column, cell) in row.iter().enumerate() {
            let label = header.get(column).map(String::as_str).unwrap_or("");
            for segment in wrap_line(&format!("{label}: {cell}"), max_width) {
                out.push_str(&segment);
                out.push('\n');
            }
        }
    }
    out
}

/// Wrap one plain line to `width` display columns on grapheme boundaries
/// (hard wrap; no word awareness). Always yields at least one segment.
pub fn wrap_line(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![text.to_string()];
    }
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_width = 0usize;
    for grapheme in text.graphemes(true) {
        let gw = grapheme
            .chars()
            .map(|c| UnicodeWidthChar::width(c).unwrap_or(0))
            .max()
            .unwrap_or(0);
        if current_width + gw > width && !current.is_empty() {
            out.push(std::mem::take(&mut current));
            current_width = 0;
        }
        current.push_str(grapheme);
        current_width += gw;
    }
    out.push(current);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_widths_use_max_cell_width() {
        let rows = vec![
            vec!["Name".into(), "Status".into()],
            vec!["demo".into(), "ok".into()],
        ];
        assert_eq!(column_widths(&rows), vec![4, 6]);
    }

    #[test]
    fn format_table_aligns_header_and_rows() {
        let rows = vec![
            vec!["Name".into(), "Value".into()],
            vec!["a".into(), "1".into()],
            vec!["longer".into(), "2".into()],
        ];
        let actual = format_table(&rows);
        assert_eq!(actual.lines().count(), 4);
        assert!(actual.starts_with("Name    Value"));
    }

    #[test]
    fn format_table_handles_empty_input() {
        assert_eq!(format_table(&[]), "");
    }

    #[test]
    fn display_width_counts_cjk_double_and_combining_zero() {
        // Two CJK chars = 4 columns; 'e' + combining acute = 1 column.
        assert_eq!(display_width("你好"), 4);
        assert_eq!(display_width("e\u{301}"), 1);
        assert_eq!(display_width("plain"), 5);
    }

    #[test]
    fn cjk_cells_align_by_display_width() {
        let rows = vec![
            vec!["Name".into(), "City".into()],
            vec!["你好".into(), "x".into()],
        ];
        let actual = format_table(&rows);
        let mut lines = actual.lines();
        // Header row padded to the CJK cell width (4), not char count (2).
        assert_eq!(lines.next(), Some("Name  City"));
        lines.next();
        assert_eq!(lines.next(), Some("你好  x   "));
    }

    #[test]
    fn narrow_table_degrades_to_records() {
        let rows = vec![
            vec!["Name".into(), "Status".into(), "Owner".into()],
            vec![
                "a-very-long-name".into(),
                "running".into(),
                "someone".into(),
            ],
        ];
        let actual = format_table_within(&rows, 20);
        assert!(actual.contains("Name: a-very-long-na"), "{actual}");
        assert!(actual.contains("Status: running"), "{actual}");
        for line in actual.lines() {
            assert!(display_width(line) <= 20, "over-wide line: {line}");
        }
    }

    #[test]
    fn wrap_line_breaks_on_grapheme_boundaries() {
        let wrapped = wrap_line("你好世界", 4);
        assert_eq!(wrapped, vec!["你好".to_string(), "世界".to_string()]);
        assert_eq!(wrap_line("", 8), vec![String::new()]);
    }
}
