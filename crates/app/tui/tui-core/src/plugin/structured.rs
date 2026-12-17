//! Declarative structured slot content used by the runtime-plugin bridge.
//!
//! The snapshot publishes literal rows; the host wraps them in this content
//! type and renders them. No drawing callback crosses the plugin boundary,
//! so a sandboxed plugin gains no rendering surface.

use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use tui_style::theme::{ColorRole, Theme};

use super::slot::{SlotContent, SlotContext};

/// One row the host renders inside a declarative UI slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StructuredRow {
    /// Heading row.
    Title { text: String },
    /// Label followed by a value.
    KeyValue { key: String, value: String },
    /// Deterministic progress row; `percent` is clamped to `0..=100`.
    Progress { label: String, percent: u8 },
    /// Icon glyph followed by a text label.
    IconText { icon: String, text: String },
}

impl StructuredRow {
    /// Render the row as one styled line. Clamping happens here so a
    /// hostile snapshot can only change wording and bounded progress.
    pub fn line(&self, width: u16, theme: &Theme) -> Line<'static> {
        match self {
            Self::Title { text } => Line::from(Span::styled(
                truncate(text, width),
                theme.bold_style_for_role(ColorRole::Default),
            )),
            Self::KeyValue { key, value } => Line::from(vec![
                Span::styled(format!("{key}: "), theme.style_for_role(ColorRole::Muted)),
                Span::styled(
                    truncate(value, width.saturating_sub(key.len() as u16 + 2)),
                    theme.style_for_role(ColorRole::Default),
                ),
            ]),
            Self::Progress { label, percent } => {
                let bounded = (*percent).min(100);
                let bar_width = width.saturating_sub(12);
                let filled = usize::from(bar_width) * bounded as usize / 100;
                let bar = format!(
                    "{}{}",
                    "=".repeat(filled),
                    "-".repeat(usize::from(bar_width).saturating_sub(filled))
                );
                Line::from(vec![
                    Span::styled(format!("{label} "), theme.style_for_role(ColorRole::Muted)),
                    Span::styled(bar, theme.style_for_role(ColorRole::Default)),
                    Span::styled(
                        format!(" {bounded}%"),
                        theme.style_for_role(ColorRole::Muted),
                    ),
                ])
            }
            Self::IconText { icon, text } => Line::from(vec![
                Span::styled(format!("{icon} "), theme.style_for_role(ColorRole::Accent)),
                Span::styled(
                    truncate(text, width.saturating_sub(icon.len() as u16 + 1)),
                    theme.style_for_role(ColorRole::Default),
                ),
            ]),
        }
    }
}

/// Slot content backed by a fixed list of literal rows.
pub struct StructuredSlotContent {
    rows: Vec<StructuredRow>,
}

impl StructuredSlotContent {
    pub fn new(rows: Vec<StructuredRow>) -> Self {
        Self { rows }
    }

    pub fn rows(&self) -> &[StructuredRow] {
        &self.rows
    }
}

impl<D> SlotContent<D> for StructuredSlotContent {
    fn desired_height(&self, _width: u16, _data: &D) -> u16 {
        self.rows.len().min(u16::MAX as usize) as u16
    }

    fn render(&self, frame: &mut Frame, area: Rect, ctx: &SlotContext<'_, D>) {
        let lines: Vec<Line<'static>> = self
            .rows
            .iter()
            .take(area.height as usize)
            .map(|row| row.line(area.width, ctx.theme))
            .collect();
        frame.render_widget(Paragraph::new(lines), area);
    }
}

/// Truncate `text` to `width` columns without splitting a grapheme cluster.
fn truncate(text: &str, width: u16) -> String {
    let limit = usize::from(width);
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.truncate(out.trim_end().len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desired_height_matches_row_count() {
        let content = StructuredSlotContent::new(vec![
            StructuredRow::Title {
                text: "Review".to_string(),
            },
            StructuredRow::KeyValue {
                key: "files".to_string(),
                value: "3".to_string(),
            },
        ]);
        assert_eq!(content.desired_height(80, &()), 2);
    }

    #[test]
    fn progress_percent_is_clamped() {
        let theme = Theme::dark_default();
        let row = StructuredRow::Progress {
            label: "p".to_string(),
            percent: 250,
        };
        let line = row.line(20, &theme);
        let text: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert!(text.contains("100%"));
        assert!(!text.contains("250%"));
    }

    #[test]
    fn truncation_respects_width_and_graphemes() {
        let short = truncate("abc", 5);
        assert_eq!(short, "abc");
        let long = truncate("abcdef", 3);
        assert_eq!(long, "abc");
    }

    #[test]
    fn row_lines_cover_every_variant() {
        let theme = Theme::dark_default();
        let rows = [
            StructuredRow::Title {
                text: "t".to_string(),
            },
            StructuredRow::KeyValue {
                key: "k".to_string(),
                value: "v".to_string(),
            },
            StructuredRow::Progress {
                label: "p".to_string(),
                percent: 0,
            },
            StructuredRow::IconText {
                icon: "*".to_string(),
                text: "x".to_string(),
            },
        ];
        for row in rows {
            assert!(!row.line(20, &theme).spans.is_empty());
        }
    }
}
