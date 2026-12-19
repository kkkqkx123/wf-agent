//! Prompt-update confirmation view for the interactive session: the
//! pure view/state machine.
//!
//! [`PromptUpdateView`] parses the persisted `prompt_update`
//! interaction payload (proposal statistics plus both rendered
//! headers), renders the change statistics with a short diff preview,
//! and maps keymap actions (`Apply` / `Defer` / `ToggleDiff`) onto a
//! [`PromptUpdateOutcome`]. The full-screen diff is the existing
//! read-only diff viewer fed by [`PromptUpdateView::unified_diff_text`];
//! the domain-side handler lives with the interactive controller.

use serde_json::Value;

use tui_core::keymap::KeyAction;
use tui_core::text_diff::{DiffLine, DiffLineSign};

/// Whether the candidate replaces the active header or removes it
/// because the configured prompt template no longer exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptUpdateKind {
    Replacement,
    Removal,
}

/// The decision the view produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptUpdateOutcome {
    /// Adopt the candidate (or perform the removal) for this task.
    Apply,
    /// Keep the active header for this task.
    Defer,
}

/// Pure prompt-update view state: the parsed interaction payload, the
/// computed line diff and the rendering / decision mapping. Owned by
/// the footer while `FooterView::PromptUpdate` is active.
#[derive(Debug, Clone)]
pub struct PromptUpdateView {
    interaction_id: String,
    prompt: String,
    kind: PromptUpdateKind,
    added_lines: usize,
    removed_lines: usize,
    active_chars: usize,
    candidate_chars: usize,
    diff: Vec<DiffLine>,
}

impl PromptUpdateView {
    /// Parse a prompt-update view from the interaction request
    /// payload. Missing statistics are recomputed from the two header
    /// texts; missing texts degrade to empty strings (a removal
    /// candidate is empty by construction).
    pub fn from_request(interaction_id: impl Into<String>, request: &Value) -> Self {
        let kind = if request.get("update_kind").and_then(Value::as_str) == Some("removal") {
            PromptUpdateKind::Removal
        } else {
            PromptUpdateKind::Replacement
        };
        let active_text = request
            .get("active_text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let candidate_text = request
            .get("candidate_text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let diff = tui_core::text_diff::diff_lines(&active_text, &candidate_text);
        let (computed_added, computed_removed) =
            tui_core::text_diff::diff_stats(&active_text, &candidate_text);
        let added_lines = request
            .get("added_lines")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(computed_added);
        let removed_lines = request
            .get("removed_lines")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(computed_removed);
        let active_chars = request
            .get("active_chars")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or_else(|| active_text.chars().count());
        let candidate_chars = request
            .get("candidate_chars")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or_else(|| candidate_text.chars().count());
        Self {
            interaction_id: interaction_id.into(),
            prompt: request
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("System prompt changed. Apply the update for this task?")
                .to_string(),
            kind,
            added_lines,
            removed_lines,
            active_chars,
            candidate_chars,
            diff,
        }
    }

    /// The interaction this view belongs to.
    pub fn interaction_id(&self) -> &str {
        &self.interaction_id
    }

    /// The confirmation prompt text from the request payload.
    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    /// Whether this update removes the active header.
    pub fn is_removal(&self) -> bool {
        self.kind == PromptUpdateKind::Removal
    }

    /// Title line for the view.
    pub fn title(&self) -> &'static str {
        match self.kind {
            PromptUpdateKind::Replacement => "System prompt update",
            PromptUpdateKind::Removal => "System prompt removal",
        }
    }

    /// One-line change statistics: line churn and character counts.
    pub fn stats_line(&self) -> String {
        match self.kind {
            PromptUpdateKind::Replacement => format!(
                "+{} / -{} lines · {} → {} chars",
                self.added_lines, self.removed_lines, self.active_chars, self.candidate_chars
            ),
            PromptUpdateKind::Removal => format!(
                "removes the system prompt · -{} lines · {} → 0 chars",
                self.removed_lines, self.active_chars
            ),
        }
    }

    /// The line diff between the active and candidate headers.
    pub fn diff_lines(&self) -> &[DiffLine] {
        &self.diff
    }

    /// Unified-diff text for the full-screen diff viewer.
    pub fn unified_diff_text(&self) -> String {
        self.diff
            .iter()
            .map(|row| format!("{}{}", row.sign.prefix(), row.text))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Title for the full-screen diff viewer.
    pub fn diff_title(&self) -> String {
        format!("{} diff", self.title())
    }

    /// The `response_data` payload posted back for an outcome. The
    /// decision parser accepts this shape directly.
    pub fn response_value(outcome: PromptUpdateOutcome) -> Value {
        match outcome {
            PromptUpdateOutcome::Apply => serde_json::json!({"decision": "apply"}),
            PromptUpdateOutcome::Defer => serde_json::json!({"decision": "defer"}),
        }
    }

    /// Short human-readable answer for the scrollback echo.
    pub fn answer_text(&self, outcome: PromptUpdateOutcome) -> String {
        match (self.kind, outcome) {
            (PromptUpdateKind::Replacement, PromptUpdateOutcome::Apply) => {
                "applied the new system prompt".to_string()
            }
            (PromptUpdateKind::Removal, PromptUpdateOutcome::Apply) => {
                "removed the system prompt".to_string()
            }
            (_, PromptUpdateOutcome::Defer) => "kept the current system prompt".to_string(),
        }
    }

    /// Key hints line, derived from the command registry.
    pub fn hints(&self) -> String {
        format!(
            "system prompt ({})",
            tui_core::command::hint_line(tui_core::keymap::KeymapContext::PromptUpdate)
        )
    }

    /// Render the view rows for the given width and viewport height:
    /// title, prompt, statistics, a changed-lines preview and the
    /// hints line pinned to the last row.
    pub fn render_lines(&self, width: usize, height: usize) -> Vec<ratatui::text::Line<'static>> {
        use ratatui::text::{Line, Span};
        if height == 0 {
            return Vec::new();
        }
        let mut lines: Vec<Line<'static>> = vec![
            Line::from(Span::raw(self.title())),
            Line::from(Span::raw(truncate(&self.prompt, width))),
            Line::from(Span::raw(truncate(&self.stats_line(), width))),
        ];
        let preview_rows = height.saturating_sub(lines.len() + 1);
        let mut shown = 0usize;
        for row in self
            .diff
            .iter()
            .filter(|row| row.sign != DiffLineSign::Context)
        {
            if shown >= preview_rows {
                break;
            }
            let text = format!("{}{}", row.sign.prefix(), row.text);
            lines.push(Line::from(Span::raw(truncate(&text, width))));
            shown += 1;
        }
        if shown == 0 && preview_rows > 0 {
            lines.push(Line::from(Span::raw("(no textual changes)")));
        }
        while lines.len() + 1 > height {
            lines.remove(lines.len() - 1);
        }
        lines.push(Line::from(Span::raw(truncate(&self.hints(), width))));
        lines
    }
}

impl tui_core::renderable::Renderable for PromptUpdateView {
    fn render(&self, area: ratatui::layout::Rect, buf: &mut ratatui::buffer::Buffer) {
        let width = usize::from(area.width.max(1));
        let height = usize::from(area.height);
        let lines = self.render_lines(width, height);
        for (i, line) in lines.iter().enumerate() {
            if i as u16 >= area.height {
                break;
            }
            let row = ratatui::layout::Rect {
                x: area.x,
                y: area.y + i as u16,
                width: area.width,
                height: 1,
            };
            crate::footer::render_line_into(row, buf, line);
        }
    }

    fn desired_height(&self, _width: u16) -> u16 {
        10
    }
}

/// Truncate to `width` columns on a grapheme boundary.
fn truncate(text: &str, width: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;
    let mut out = String::new();
    let mut w = 0usize;
    for g in text.graphemes(true) {
        let gw = g.width();
        if w + gw > width {
            break;
        }
        out.push_str(g);
        w += gw;
    }
    out
}

/// Map a keymap action (PromptUpdate context) onto a decision outcome.
/// `ToggleDiff` is handled by the caller (it opens the viewer instead
/// of deciding), so it maps to `None` here.
pub fn outcome_for_action(action: KeyAction) -> Option<PromptUpdateOutcome> {
    match action {
        KeyAction::Apply => Some(PromptUpdateOutcome::Apply),
        KeyAction::Defer | KeyAction::Cancel | KeyAction::Back => Some(PromptUpdateOutcome::Defer),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn view(request: Value) -> PromptUpdateView {
        PromptUpdateView::from_request("ui-prompt-1", &request)
    }

    #[test]
    fn parses_replacement_payload_and_stats() {
        let v = view(json!({
            "prompt": "System prompt changed. Apply?",
            "update_kind": "replacement",
            "added_lines": 2,
            "removed_lines": 1,
            "active_chars": 10,
            "candidate_chars": 12,
            "active_text": "one\ntwo\n",
            "candidate_text": "one\n2\nthree\n",
        }));
        assert!(!v.is_removal());
        assert_eq!(v.title(), "System prompt update");
        assert_eq!(v.stats_line(), "+2 / -1 lines · 10 → 12 chars");
        assert_eq!(v.diff_title(), "System prompt update diff");
    }

    #[test]
    fn recomputes_missing_statistics_from_texts() {
        let v = view(json!({
            "active_text": "a\nb\n",
            "candidate_text": "a\nx\ny\n",
        }));
        assert_eq!(v.stats_line(), "+2 / -1 lines · 4 → 6 chars");
        let signs: Vec<DiffLineSign> = v.diff_lines().iter().map(|row| row.sign).collect();
        assert!(signs.contains(&DiffLineSign::Add));
        assert!(signs.contains(&DiffLineSign::Remove));
    }

    #[test]
    fn parses_removal_payload() {
        let v = view(json!({
            "update_kind": "removal",
            "removed_lines": 3,
            "active_chars": 42,
            "candidate_chars": 0,
            "active_text": "one\ntwo\nthree\n",
            "candidate_text": "",
        }));
        assert!(v.is_removal());
        assert_eq!(v.title(), "System prompt removal");
        assert!(v.stats_line().contains("removes the system prompt"));
        assert_eq!(
            v.answer_text(PromptUpdateOutcome::Apply),
            "removed the system prompt"
        );
        assert_eq!(
            v.answer_text(PromptUpdateOutcome::Defer),
            "kept the current system prompt"
        );
    }

    #[test]
    fn outcomes_map_from_actions_and_encode_decisions() {
        assert_eq!(
            outcome_for_action(KeyAction::Apply),
            Some(PromptUpdateOutcome::Apply)
        );
        assert_eq!(
            outcome_for_action(KeyAction::Defer),
            Some(PromptUpdateOutcome::Defer)
        );
        assert_eq!(
            outcome_for_action(KeyAction::Cancel),
            Some(PromptUpdateOutcome::Defer)
        );
        assert_eq!(outcome_for_action(KeyAction::ToggleDiff), None);
        assert_eq!(
            PromptUpdateView::response_value(PromptUpdateOutcome::Apply),
            json!({"decision": "apply"})
        );
        assert_eq!(
            PromptUpdateView::response_value(PromptUpdateOutcome::Defer),
            json!({"decision": "defer"})
        );
    }

    #[test]
    fn render_lines_show_stats_preview_and_hints() {
        let v = view(json!({
            "prompt": "System prompt changed. Apply?",
            "active_text": "keep\nold\n",
            "candidate_text": "keep\nnew\n",
        }));
        let lines = v.render_lines(80, 10);
        let text: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
        assert!(text[0].contains("System prompt update"), "{text:?}");
        assert!(text[1].contains("Apply?"), "{text:?}");
        assert!(text[2].contains("+1 / -1 lines"), "{text:?}");
        assert!(text.iter().any(|line| line.contains("-old")), "{text:?}");
        assert!(text.iter().any(|line| line.contains("+new")), "{text:?}");
        assert!(text.last().unwrap().contains("Apply prompt"), "{text:?}");
        // The hints line stays pinned when the viewport is short.
        let short = v.render_lines(80, 3);
        assert_eq!(short.len(), 3);
        assert!(short.last().unwrap().to_string().contains("Apply prompt"));
    }

    #[test]
    fn unified_diff_text_carries_signs() {
        let v = view(json!({
            "active_text": "a\nb\n",
            "candidate_text": "a\nx\n",
        }));
        assert_eq!(v.unified_diff_text(), " a\n-b\n+x");
    }
}
