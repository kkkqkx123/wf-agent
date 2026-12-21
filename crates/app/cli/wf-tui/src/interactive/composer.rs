//! Interactive composer: cursor, copy text and staged removal.

use super::*;

impl InteractiveController {
    /// Move the composer cursor to a click cell. Returns whether the cursor
    /// moved and a frame is due.
    pub fn move_composer_cursor_to_cell(&mut self, col: u16, row: u16) -> bool {
        let Some(area) = self.last_input_area else {
            return false;
        };
        let Some(byte) = self.footer.composer.byte_at_input_cell(area, col, row) else {
            return false;
        };
        self.footer.composer.set_cursor(byte)
    }

    /// Queue a copy of the current composer selection with pasted
    /// placeholders expanded. Returns whether a payload was queued.
    pub fn copy_composer_selection(&mut self) -> bool {
        if !self.copy_policy.allowed {
            self.pending_copy_notice = Some(self.copy_policy.deny_notice().to_string());
            return false;
        }
        let selected = self.footer.composer.selected_text();
        if selected.trim().is_empty() {
            return false;
        }
        let expanded = self.expand_pasted_parts(&selected);
        match crate::terminal::sanitize_copy_text(&expanded) {
            Some(clean) => {
                self.pending_copy = Some(crate::copy::PendingCopy::new(clean, "selection"));
                true
            }
            None => false,
        }
    }

    /// Cut the composer selection into the kill buffer and queue its
    /// expanded text for copy. Returns whether anything was cut.
    pub fn cut_composer_selection(&mut self) -> bool {
        if !self.footer.composer.has_selection() {
            return false;
        }
        let queued = self.copy_composer_selection();
        self.footer.composer.cut_selection();
        self.prune_staged_to_composer();
        self.sync_mention_route();
        queued
    }

    /// Select the semantic word at a click cell. Returns whether a
    /// range was selected.
    pub fn select_composer_word_at_cell(&mut self, col: u16, row: u16) -> bool {
        let Some(area) = self.last_input_area else {
            return false;
        };
        let Some(byte) = self.footer.composer.byte_at_input_cell(area, col, row) else {
            return false;
        };
        let Some(range) = self.footer.composer.semantic_range_at(byte) else {
            return false;
        };
        self.footer.composer.select_range(range.start, range.end);
        true
    }

    /// Expand a collapsed paste placeholder when a click lands inside
    /// it: the label is replaced by its stored body and unregistered.
    /// Returns whether an expansion happened.
    pub fn expand_pasted_at_cell(&mut self, col: u16, row: u16) -> bool {
        let Some(area) = self.last_input_area else {
            return false;
        };
        let Some(byte) = self.footer.composer.byte_at_input_cell(area, col, row) else {
            return false;
        };
        let parts = self.pasted_parts.clone();
        let content = self.footer.composer.content().to_string();
        for (label, body) in &parts {
            let Some(start) = content.find(label.as_str()) else {
                continue;
            };
            let end = start + label.len();
            if byte >= start && byte <= end {
                let expanded = format!("{}{}{}", &content[..start], body, &content[end..]);
                self.footer.composer.set_text(expanded);
                self.footer.composer.set_cursor(start + body.len());
                self.pasted_parts.retain(|(l, _)| l != label);
                return true;
            }
        }
        false
    }

    /// Select the whole composer buffer (triple-click).
    pub fn select_all_composer(&mut self) {
        self.footer.composer.select_all();
    }

    /// Full composer buffer for triple-click copy.
    pub fn composer_text(&self) -> String {
        self.footer.composer.content().to_string()
    }

    /// Clipboard text for the whole composer buffer. Every staged
    /// placeholder expands to its label plus a resolvable description
    /// while mentions stay verbatim, so cross-session pastes keep meaning.
    pub fn composer_copy_text(&self) -> String {
        self.expanded_composer_copy_text()
    }

    /// Expand one copied token when it matches a staged placeholder.
    /// Orphan labels stay verbatim; mentions are never rewritten here.
    pub(crate) fn expand_placeholder_copy(&self, token: &str) -> String {
        if let Some((_, body)) = self.pasted_parts.iter().find(|(label, _)| label == token) {
            return body.clone();
        }
        if let Some(describe) = self.describe_placeholder(token) {
            return format!("{token} ({describe})");
        }
        token.to_string()
    }

    /// Expand every staged placeholder in the buffer for clipboard use.
    /// Submit and history paths keep the raw buffer plus vectors. Spans are
    /// replaced from the end so earlier byte ranges stay valid while pasted
    /// labels grow into their bodies.
    pub(crate) fn expanded_composer_copy_text(&self) -> String {
        let mut text = self.footer.composer.content().to_string();
        for span in self
            .footer
            .composer
            .attachment_spans()
            .into_iter()
            .rev()
        {
            let token = text[span.range.clone()].to_string();
            let replacement = self.expand_placeholder_copy(&token);
            if replacement != token {
                text.replace_range(span.range, &replacement);
            }
        }
        text
    }

    /// Human description behind a staged placeholder label, if staged.
    pub(crate) fn describe_placeholder(&self, label: &str) -> Option<String> {
        if let Some(pos) = self.staged_image_labels.iter().position(|l| l == label) {
            return self
                .staged_images
                .get(pos)
                .map(wf_cli_shared::turn::describe_user_image);
        }
        if let Some(pos) = self
            .staged_attachment_labels
            .iter()
            .position(|l| l == label)
        {
            return self
                .staged_attachments
                .get(pos)
                .map(wf_cli_shared::turn::describe_user_attachment);
        }
        None
    }

    /// Remove one staged image by its 1-based list number. The matching
    /// placeholder leaves the composer together with its payload.
    pub fn remove_staged_image_at(&mut self, index: usize) -> String {
        if index == 0 || index > self.staged_images.len() {
            return format!("no staged image {index} (1..={})", self.staged_images.len());
        }
        let at = index - 1;
        self.staged_images.remove(at);
        let label = self.staged_image_labels.remove(at);
        self.footer
            .composer
            .remove_attachment_labels(std::slice::from_ref(&label));
        self.sync_mention_route();
        format!("removed staged image {index} {label}")
    }

    /// Remove one staged text file by its 1-based list number.
    pub fn remove_staged_attachment_at(&mut self, index: usize) -> String {
        if index == 0 || index > self.staged_attachments.len() {
            return format!(
                "no staged file {index} (1..={})",
                self.staged_attachments.len()
            );
        }
        let at = index - 1;
        self.staged_attachments.remove(at);
        let label = self.staged_attachment_labels.remove(at);
        self.footer
            .composer
            .remove_attachment_labels(std::slice::from_ref(&label));
        self.sync_mention_route();
        format!("removed staged file {index} {label}")
    }
}
