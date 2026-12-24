//! Document-sync state for one language-server session.
//!
//! The registry mirrors what the bridge told the server (`didOpen`,
//! incremental `didChange`, `didSave`, `didClose`) so a crashed server
//! can be restarted and every open document replayed, and so stale
//! diagnostics can be recognized by version. Incremental changes carry
//! LSP UTF-16 ranges; applying them goes through
//! [`crate::position`] conversion on the affected lines.

use dashmap::DashMap;
use serde_json::Value;

use crate::error::{LspError, LspResult};
use crate::position;

#[derive(Debug, Clone, PartialEq)]
pub struct DocumentState {
    pub uri: String,
    pub language_id: String,
    pub version: i64,
    pub text: String,
}

/// Hard cap on tracked documents per session. Beyond it, new opens are
/// not tracked for crash replay (forwarding continues; only replay
/// fidelity degrades), so a workspace-wide bug cannot grow the
/// registry without bound.
pub const MAX_TRACKED_DOCUMENTS: usize = 1024;

#[derive(Default)]
pub struct DocumentRegistry {
    documents: DashMap<String, DocumentState>,
}

fn range_point(value: &Value) -> Option<(usize, usize)> {
    let line = value.get("line")?.as_u64()? as usize;
    let character = value.get("character")?.as_u64()? as usize;
    Some((line, character))
}

/// Apply one incremental change (UTF-16 range) to `text`.
pub fn apply_text_change(text: &str, range: &Value, new_text: &str) -> LspResult<String> {
    let (start_line, start_col) = range
        .get("start")
        .and_then(range_point)
        .ok_or_else(|| LspError::protocol("change range is missing its start point"))?;
    let (end_line, end_col) = range
        .get("end")
        .and_then(range_point)
        .ok_or_else(|| LspError::protocol("change range is missing its end point"))?;

    // Line spans including terminators, so byte offsets stay exact for
    // both LF and CRLF documents.
    let mut spans: Vec<(usize, usize, usize)> = Vec::new(); // (content_start, content_end, next_start)
    let mut offset = 0usize;
    for chunk in text.split_inclusive('\n') {
        let content_end = offset + chunk.trim_end_matches(['\r', '\n']).len();
        spans.push((offset, content_end, offset + chunk.len()));
        offset += chunk.len();
    }
    if text.is_empty() || text.ends_with('\n') {
        spans.push((offset, offset, offset));
    }

    let to_byte = |line: usize, col_utf16: usize| -> LspResult<usize> {
        let (line_start, content_end, _) = spans
            .get(line)
            .copied()
            .ok_or_else(|| LspError::protocol(format!("change references missing line {line}")))?;
        let content = &text[line_start..content_end];
        let byte = position::utf16_offset_to_utf8_byte(content, col_utf16).ok_or_else(|| {
            LspError::protocol(format!(
                "change column {col_utf16} does not land on a character boundary"
            ))
        })?;
        Ok(line_start + byte)
    };

    let start = to_byte(start_line, start_col)?;
    let end = to_byte(end_line, end_col)?;
    if end < start {
        return Err(LspError::protocol(
            "change range end precedes its start".to_string(),
        ));
    }
    let mut next = String::with_capacity(text.len() - (end - start) + new_text.len());
    next.push_str(&text[..start]);
    next.push_str(new_text);
    next.push_str(&text[end..]);
    Ok(next)
}

impl DocumentRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(&self, uri: &str, language_id: &str, version: i64, text: &str) {
        if !self.documents.contains_key(uri) && self.documents.len() >= MAX_TRACKED_DOCUMENTS {
            tracing::warn!(
                uri = %uri,
                cap = MAX_TRACKED_DOCUMENTS,
                "document tracking cap reached; document will not replay after a restart"
            );
            return;
        }
        self.documents.insert(
            uri.to_string(),
            DocumentState {
                uri: uri.to_string(),
                language_id: language_id.to_string(),
                version,
                text: text.to_string(),
            },
        );
    }

    /// Apply one `didChange` payload (full or incremental changes,
    /// applied in order) and stamp the new version.
    pub fn change(&self, uri: &str, version: i64, changes: &[Value]) -> LspResult<()> {
        let mut entry = self
            .documents
            .get_mut(uri)
            .ok_or_else(|| LspError::protocol(format!("didChange for unopened document {uri}")))?;
        for change in changes {
            let new_text = change
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| LspError::protocol("didChange entry carries no text"))?;
            entry.text = match change.get("range") {
                Some(range) => apply_text_change(&entry.text, range, new_text)?,
                None => new_text.to_string(),
            };
        }
        entry.version = version;
        Ok(())
    }

    pub fn close(&self, uri: &str) -> Option<DocumentState> {
        self.documents.remove(uri).map(|(_, state)| state)
    }

    pub fn get(&self, uri: &str) -> Option<DocumentState> {
        self.documents.get(uri).map(|entry| entry.value().clone())
    }

    pub fn version_of(&self, uri: &str) -> Option<i64> {
        self.documents.get(uri).map(|entry| entry.version)
    }

    /// Every tracked document, for restart replay.
    pub fn snapshot(&self) -> Vec<DocumentState> {
        self.documents
            .iter()
            .map(|entry| entry.value().clone())
            .collect()
    }

    pub fn len(&self) -> usize {
        self.documents.len()
    }

    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }

    pub fn clear(&self) {
        self.documents.clear();
    }

    /// Current text of one tracked document, for position conversion
    /// against the exact lines the peer is referencing.
    pub fn text_of(&self, uri: &str) -> Option<String> {
        self.documents.get(uri).map(|entry| entry.text.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn open_change_close_round_trip() {
        let registry = DocumentRegistry::new();
        registry.open("file:///tmp/a.rs", "rust", 1, "hello world");
        registry
            .change(
                "file:///tmp/a.rs",
                2,
                &[json!({
                    "range": {"start": {"line": 0, "character": 6}, "end": {"line": 0, "character": 11}},
                    "text": "lsp"
                })],
            )
            .expect("incremental change applies");
        let state = registry.get("file:///tmp/a.rs").expect("document tracked");
        assert_eq!(state.text, "hello lsp");
        assert_eq!(state.version, 2);
        assert!(registry.close("file:///tmp/a.rs").is_some());
        assert!(registry.get("file:///tmp/a.rs").is_none());
    }

    #[test]
    fn incremental_edit_after_emoji_uses_utf16_columns() {
        // Line: "a😀b" — 'b' starts at UTF-16 unit 3.
        let next = apply_text_change(
            "a😀b",
            &json!({"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 4}}),
            "c",
        )
        .expect("edit applies");
        assert_eq!(next, "a😀c");
    }

    #[test]
    fn multiline_edit_spanning_lines_and_crlf() {
        let text = "one\r\ntwo\r\nthree";
        let next = apply_text_change(
            text,
            &json!({"start": {"line": 0, "character": 3}, "end": {"line": 1, "character": 0}}),
            "\r\n",
        )
        .expect("edit applies");
        assert_eq!(next, text);
        let next = apply_text_change(
            text,
            &json!({"start": {"line": 0, "character": 3}, "end": {"line": 1, "character": 3}}),
            "!",
        )
        .expect("edit applies");
        assert_eq!(next, "one!\r\nthree");
    }

    #[test]
    fn full_change_replaces_text() {
        let registry = DocumentRegistry::new();
        registry.open("file:///tmp/a.rs", "rust", 1, "old");
        registry
            .change("file:///tmp/a.rs", 2, &[json!({"text": "brand new"})])
            .expect("full change applies");
        assert_eq!(
            registry.get("file:///tmp/a.rs").expect("tracked").text,
            "brand new"
        );
    }

    #[test]
    fn tracking_cap_refuses_new_documents_but_keeps_existing() {
        let registry = DocumentRegistry::new();
        for i in 0..MAX_TRACKED_DOCUMENTS {
            registry.open(&format!("file:///tmp/f{i}.rs"), "rust", 1, "x");
        }
        registry.open("file:///tmp/overflow.rs", "rust", 1, "y");
        assert_eq!(registry.len(), MAX_TRACKED_DOCUMENTS);
        assert!(registry.get("file:///tmp/overflow.rs").is_none());
        // Re-opening a tracked document still updates it.
        registry.open("file:///tmp/f0.rs", "rust", 2, "updated");
        assert_eq!(
            registry.get("file:///tmp/f0.rs").expect("tracked").text,
            "updated"
        );
    }

    #[test]
    fn change_for_unopened_document_is_an_error() {
        let registry = DocumentRegistry::new();
        let err = registry.change("file:///tmp/nope.rs", 2, &[json!({"text": "x"})]);
        assert!(err.is_err());
    }
}
