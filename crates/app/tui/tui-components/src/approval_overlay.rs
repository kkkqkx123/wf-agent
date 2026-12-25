//! Tool approval view for the interactive session: the pure view/state
//! machine plus session-scoped remember state.
//!
//! [`ApprovalView`] renders the tool name, its risk level and description,
//! the batch context, an arguments preview and the key hints, and maps a
//! keymap action (y/a/d/n/c) onto an [`ApprovalAnswer`]. "Allow all" /
//! "deny" are session-scoped remembers — the session event loop consults
//! [`ApprovalRemembered`] to auto-answer later requests with the same call
//! fingerprint (tool, risk level and target paths).
//! The request shape is the wire `ToolApprovalRequestData` shared with the
//! server; answers post to the interaction respond endpoint.

use std::time::Duration;

use wf_types::interaction::tool_approval::ToolApprovalRequestData;

use tui_core::keymap::KeyAction;

/// How long the handler waits for the user before rejecting by timeout
/// (generous: an approval view is allowed to sit while the user thinks).
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(600);

/// Session-scoped approval memory: call fingerprints the user allowed /
/// denied "for the whole session" (a / n keys). A fingerprint includes the
/// tool name, risk level and normalized target paths, so allowing one file
/// never remembers an unrelated path for the same tool.
#[derive(Debug, Clone, Default)]
pub struct ApprovalRemembered {
    allowed: Vec<String>,
    denied: Vec<String>,
}

const PATH_PARAMETER_KEYS: &[&str] = &[
    "path",
    "file_path",
    "file",
    "filename",
    "cwd",
    "working_dir",
    "workdir",
    "directory",
    "uri",
];

fn push_path(values: &mut Vec<String>, raw: &str) {
    let normalized = wf_types::config::file_scope::normalize_scope_path(&raw.replace('\\', "/"));
    if !values.contains(&normalized) {
        values.push(normalized);
    }
}

/// Fingerprint of the approval-relevant parts of a request.
pub fn approval_fingerprint(request: &ToolApprovalRequestData) -> String {
    let mut values = Vec::new();
    for key in PATH_PARAMETER_KEYS {
        if let Some(raw) = request.parameters.get(*key).and_then(|v| v.as_str()) {
            push_path(&mut values, raw);
        }
    }
    if let Some(nested) = request
        .parameters
        .get("arguments")
        .and_then(|v| v.as_object())
    {
        for key in PATH_PARAMETER_KEYS {
            if let Some(raw) = nested.get(*key).and_then(|v| v.as_str()) {
                push_path(&mut values, raw);
            }
        }
    }
    if let Some(command) = request.parameters.get("command").and_then(|v| v.as_str()) {
        values.push(format!("command:{command}"));
    }
    if values.is_empty() {
        values.push(request.parameters.to_string());
    }
    values.sort();
    values.dedup();
    format!(
        "{}|{}|{}",
        request.tool_name,
        request.risk_level.as_deref().unwrap_or("unspecified"),
        values.join("|")
    )
}

impl ApprovalRemembered {
    /// Record a session decision for one call fingerprint.
    pub fn remember(&mut self, request: &ToolApprovalRequestData, approved: bool) {
        let key = approval_fingerprint(request);
        self.allowed.retain(|item| item != &key);
        self.denied.retain(|item| item != &key);
        if approved {
            self.allowed.push(key);
        } else {
            self.denied.push(key);
        }
    }

    /// The remembered decision for this call, if any.
    pub fn decision_for(&self, request: &ToolApprovalRequestData) -> Option<bool> {
        let key = approval_fingerprint(request);
        if self.allowed.iter().any(|item| item == &key) {
            Some(true)
        } else if self.denied.iter().any(|item| item == &key) {
            Some(false)
        } else {
            None
        }
    }

    /// Drop every remembered decision (`/new` clears the session).
    pub fn clear(&mut self) {
        self.allowed.clear();
        self.denied.clear();
    }
}

/// The approval decision attached to each key (y/a/d/n/c).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalChoice {
    /// Allow this call only (y).
    Approve,
    /// Allow and remember for the session (a).
    ApproveAll,
    /// Deny this call only; later calls ask again (d).
    DenyOnce,
    /// Deny and remember for the session (n).
    Deny,
    /// Cancel / dismiss (c, Esc) — mapped to a rejection.
    Cancel,
}

impl ApprovalChoice {
    /// Map a keymap action (Approval context) onto a choice.
    pub fn from_action(action: KeyAction) -> Option<Self> {
        match action {
            KeyAction::Approve => Some(Self::Approve),
            KeyAction::ApproveAll => Some(Self::ApproveAll),
            KeyAction::DenyOnce => Some(Self::DenyOnce),
            KeyAction::Deny => Some(Self::Deny),
            KeyAction::Cancel | KeyAction::Back => Some(Self::Cancel),
            _ => None,
        }
    }

    /// Whether the choice is session-scoped (remembered).
    pub fn remembered(self) -> Option<bool> {
        match self {
            Self::ApproveAll => Some(true),
            Self::Deny => Some(false),
            _ => None,
        }
    }
}

/// Pure approval view state: the pending request and its rendering /
/// decision mapping. Owned by the footer while `FooterView::Permission`
/// is active.
#[derive(Debug, Clone)]
pub struct ApprovalView {
    request: ToolApprovalRequestData,
}

impl ApprovalView {
    pub fn new(request: ToolApprovalRequestData) -> Self {
        Self { request }
    }

    /// The pending request.
    pub fn request(&self) -> &ToolApprovalRequestData {
        &self.request
    }

    /// Title line for the view.
    pub fn title(&self) -> String {
        format!("approve tool call: {}", self.request.tool_name)
    }

    /// Risk context lines: risk level, tool description and batch position.
    /// Empty when the request carries none (older callers, tests).
    pub fn context_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(risk) = self.request.risk_level.as_deref() {
            lines.push(format!("risk: {risk}"));
        }
        if let Some(description) = self.request.tool_description.as_deref() {
            lines.push(format!("tool: {description}"));
        }
        match (self.request.tool_index, self.request.total_tools) {
            (Some(index), Some(total)) if total > 1 => {
                lines.push(format!("batch: call {} of {total}", index + 1));
            }
            _ => {}
        }
        if let Some(queue) = self.request.pending_queue.as_ref() {
            if queue.len() > 1 {
                lines.push(format!("batch: {} calls awaiting decision", queue.len()));
            }
        }
        // Taint provenance: sensitive sources read earlier in this
        // execution, so the human approves with the flow visible.
        for source in &self.request.taint_sources {
            lines.push(format!("tainted by: {source}"));
        }
        lines
    }

    /// Whether this approval is for a file/edit tool that can show a diff.
    pub fn is_edit_tool(&self) -> bool {
        matches!(
            self.request.tool_name.as_str(),
            "edit_file" | "write_file" | "apply_patch" | "apply_diff"
        )
    }

    /// Unified-style diff preview lines for edit/file tools. Falls back to an
    /// arguments summary for tools without a reconstructable diff.
    pub fn diff_preview_lines(&self, width: usize) -> Vec<String> {
        let params = &self.request.parameters;
        let mut lines = Vec::new();
        match self.request.tool_name.as_str() {
            "edit_file" => {
                let path = params
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("<unknown>");
                lines.push(format!("file: {path}"));
                if let Some(edits) = params.get("edits").and_then(|v| v.as_array()) {
                    lines.push(format!("{} replacement(s)", edits.len()));
                    for (index, edit) in edits.iter().enumerate().take(4) {
                        lines.push(format!("--- old[{}]", index));
                        if let Some(old) = edit.get("old_string").and_then(|v| v.as_str()) {
                            for line in old.lines().take(8) {
                                lines.push(truncate_graphemes(&format!("-{line}"), width));
                            }
                        }
                        lines.push(format!("+++ new[{}]", index));
                        if let Some(new) = edit.get("new_string").and_then(|v| v.as_str()) {
                            for line in new.lines().take(8) {
                                lines.push(truncate_graphemes(&format!("+{line}"), width));
                            }
                        }
                    }
                    if edits.len() > 4 {
                        lines.push(format!("... and {} more", edits.len() - 4));
                    }
                } else {
                    lines.push("--- old".to_string());
                    if let Some(old) = params.get("old_string").and_then(|v| v.as_str()) {
                        for line in old.lines().take(20) {
                            lines.push(truncate_graphemes(&format!("-{line}"), width));
                        }
                    }
                    lines.push("+++ new".to_string());
                    if let Some(new) = params.get("new_string").and_then(|v| v.as_str()) {
                        for line in new.lines().take(20) {
                            lines.push(truncate_graphemes(&format!("+{line}"), width));
                        }
                    }
                }
            }
            "write_file" => {
                let path = params
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("<unknown>");
                lines.push(format!("file: {path}"));
                lines.push("+++ new file".to_string());
                if let Some(content) = params.get("content").and_then(|v| v.as_str()) {
                    for line in content.lines().take(20) {
                        lines.push(truncate_graphemes(&format!("+{line}"), width));
                    }
                }
            }
            "apply_patch" | "apply_diff" => {
                if let Some(patch) = params
                    .get("patch")
                    .or_else(|| params.get("diff"))
                    .and_then(|v| v.as_str())
                {
                    for line in patch.lines().take(40) {
                        lines.push(truncate_graphemes(line, width));
                    }
                } else {
                    lines.push(self.arguments_preview(width));
                }
            }
            _ => lines.push(self.arguments_preview(width)),
        }
        if lines.is_empty() {
            lines.push(self.arguments_preview(width));
        }
        lines
    }

    /// Compact single-line arguments preview (pretty JSON truncated).
    pub fn arguments_preview(&self, width: usize) -> String {
        let pretty =
            serde_json::to_string(&self.request.parameters).unwrap_or_else(|_| "{}".to_string());
        truncate_graphemes(&pretty, width)
    }

    /// Key hints line, derived from the command registry.
    pub fn hints(&self) -> String {
        tui_core::command::hint_line(tui_core::keymap::KeymapContext::Approval)
    }

    /// Apply a choice to the pending request.
    pub fn apply(&self, choice: ApprovalChoice) -> ApprovalAnswer {
        match choice {
            ApprovalChoice::Approve | ApprovalChoice::ApproveAll => ApprovalAnswer::approved(),
            ApprovalChoice::DenyOnce => {
                ApprovalAnswer::rejected("denied by the user (this call only)")
            }
            ApprovalChoice::Deny => ApprovalAnswer::rejected("denied by the user (session)"),
            ApprovalChoice::Cancel => ApprovalAnswer::rejected("cancelled by the user"),
        }
    }
}

/// The user's answer to one approval request: posts as the interaction
/// `response_data` body.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalAnswer {
    pub approved: bool,
    pub rejection_reason: Option<String>,
}

impl ApprovalAnswer {
    pub fn approved() -> Self {
        Self {
            approved: true,
            rejection_reason: None,
        }
    }

    pub fn rejected(reason: impl Into<String>) -> Self {
        Self {
            approved: false,
            rejection_reason: Some(reason.into()),
        }
    }

    /// Wire body for the interaction respond endpoint.
    pub fn into_response_value(self) -> serde_json::Value {
        match self.rejection_reason {
            Some(reason) => serde_json::json!({"approved": false, "rejection_reason": reason}),
            None => serde_json::json!({"approved": self.approved}),
        }
    }
}

impl tui_core::renderable::Renderable for ApprovalView {
    fn render(&self, area: ratatui::layout::Rect, buf: &mut ratatui::buffer::Buffer) {
        use ratatui::text::{Line, Span};

        let width = usize::from(area.width.max(1));
        let mut lines: Vec<Line<'static>> = vec![
            Line::from(Span::raw(self.title())),
            Line::from(Span::raw("")),
        ];
        let context = self.context_lines();
        for line in &context {
            lines.push(Line::from(Span::raw(line.clone())));
        }
        if !context.is_empty() {
            lines.push(Line::from(Span::raw("")));
        }
        // Reserve room for the trailing blank + hints line so clipping
        // at small heights eats preview rows, never the hints.
        let reserved = 4 + context.len() as u16 + usize::from(!context.is_empty()) as u16;
        let preview_rows = area.height.saturating_sub(reserved) as usize;
        let mut remaining = preview_rows;
        if self.is_edit_tool() {
            for line in self.diff_preview_lines(width.saturating_sub(2)) {
                if remaining == 0 {
                    break;
                }
                lines.push(Line::from(Span::raw(line)));
                remaining -= 1;
            }
        } else {
            let preview = self.arguments_preview(width.saturating_sub(2));
            for chunk in crate::footer::wrap_columns(&preview, width.saturating_sub(2)) {
                if remaining == 0 {
                    break;
                }
                lines.push(Line::from(Span::raw(chunk)));
                remaining -= 1;
            }
        }
        lines.push(Line::from(Span::raw("")));
        lines.push(Line::from(Span::raw(self.hints())));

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
        12 + self.context_lines().len() as u16
    }
}
fn truncate_graphemes(text: &str, width: usize) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(tool: &str) -> ToolApprovalRequestData {
        ToolApprovalRequestData {
            tool_call_id: "call-1".to_string(),
            tool_name: tool.to_string(),
            tool_description: None,
            parameters: json!({ "path": "/workspace/a.txt", "content": "one" }),
            risk_level: None,
            resolved_domains: None,
            pending_queue: None,
            batch_id: None,
            tool_index: None,
            total_tools: None,
            execution_id: None,
            taint_sources: Vec::new(),
        }
    }

    #[test]
    fn choices_map_from_keymap_actions() {
        assert_eq!(
            ApprovalChoice::from_action(KeyAction::Approve),
            Some(ApprovalChoice::Approve)
        );
        assert_eq!(
            ApprovalChoice::from_action(KeyAction::ApproveAll),
            Some(ApprovalChoice::ApproveAll)
        );
        assert_eq!(
            ApprovalChoice::from_action(KeyAction::DenyOnce),
            Some(ApprovalChoice::DenyOnce)
        );
        assert_eq!(
            ApprovalChoice::from_action(KeyAction::Deny),
            Some(ApprovalChoice::Deny)
        );
        assert_eq!(
            ApprovalChoice::from_action(KeyAction::Cancel),
            Some(ApprovalChoice::Cancel)
        );
        assert_eq!(ApprovalChoice::from_action(KeyAction::Submit), None);
    }

    #[test]
    fn remembered_decisions_are_path_scoped() {
        let mut mem = ApprovalRemembered::default();
        let first = request("write_file");
        assert_eq!(mem.decision_for(&first), None);
        mem.remember(&first, true);
        assert_eq!(mem.decision_for(&first), Some(true));

        let mut other = request("write_file");
        other.parameters = json!({ "path": "/workspace/b.txt", "content": "two" });
        assert_eq!(mem.decision_for(&other), None);

        // A later deny on the same fingerprint overrides the earlier allow.
        mem.remember(&first, false);
        assert_eq!(mem.decision_for(&first), Some(false));
        mem.clear();
        assert_eq!(mem.decision_for(&first), None);
    }

    #[test]
    fn view_applies_choices_to_results() {
        let view = ApprovalView::new(request("execute_command"));
        assert!(view.apply(ApprovalChoice::Approve).approved);
        assert!(view.apply(ApprovalChoice::ApproveAll).approved);
        let denied = view.apply(ApprovalChoice::DenyOnce);
        assert!(!denied.approved);
        assert!(denied.rejection_reason.unwrap().contains("only"));
        let cancelled = view.apply(ApprovalChoice::Cancel);
        assert!(!cancelled.approved);
        assert!(cancelled.rejection_reason.unwrap().contains("cancelled"));
    }

    #[test]
    fn arguments_preview_truncates_to_width() {
        let mut command_request = request("execute_command");
        command_request.parameters = json!({ "command": "rm -rf /tmp/x" });
        let view = ApprovalView::new(command_request);
        let short = view.arguments_preview(8);
        assert!(short.chars().count() <= 8, "{short}");
        let full = view.arguments_preview(200);
        assert!(full.contains("rm -rf"));
    }
}
