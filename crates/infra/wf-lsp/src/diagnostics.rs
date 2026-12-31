//! `publishDiagnostics` bookkeeping.
//!
//! Servers publish per-URI diagnostic sets, optionally stamped with the
//! document version they were computed against. A set stamped older
//! than the version the registry has already moved past is stale and
//! dropped; an unstamped set is always accepted because many servers
//! never send the field. The snapshot feeds the Problems panel and the
//! diagnostics REST read, including files that were never opened.

use std::sync::atomic::{AtomicUsize, Ordering};

use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticEntry {
    /// LSP severity: 1 error, 2 warning, 3 information, 4 hint.
    pub severity: u32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub line: u32,
    pub character: u32,
    pub end_line: u32,
    pub end_character: u32,
}

fn code_to_string(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

/// Parse one `textDocument/publishDiagnostics` parameter object into
/// `(uri, version, entries)`. Missing members degrade to empty rather
/// than failing the whole notification.
pub fn parse_publish(params: &Value) -> (String, Option<i64>, Vec<DiagnosticEntry>) {
    let uri = params
        .get("uri")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let version = params.get("version").and_then(Value::as_i64);
    let mut entries = Vec::new();
    if let Some(list) = params.get("diagnostics").and_then(Value::as_array) {
        for item in list {
            let range = item.get("range").cloned().unwrap_or(Value::Null);
            let point = |name: &str| -> (u32, u32) {
                let p = range.get(name).cloned().unwrap_or(Value::Null);
                (
                    p.get("line").and_then(Value::as_u64).unwrap_or(0) as u32,
                    p.get("character").and_then(Value::as_u64).unwrap_or(0) as u32,
                )
            };
            let (line, character) = point("start");
            let (end_line, end_character) = point("end");
            entries.push(DiagnosticEntry {
                severity: item.get("severity").and_then(Value::as_u64).unwrap_or(1) as u32,
                message: item
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                source: item
                    .get("source")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                code: code_to_string(item.get("code")),
                line,
                character,
                end_line,
                end_character,
            });
        }
    }
    (uri, version, entries)
}

/// Default per-document diagnostic cap. A server that reports more is
/// truncated to the first entries in publication order; the snapshot
/// stays bounded so a pathological workspace cannot grow memory
/// without limit.
pub const DEFAULT_MAX_PER_URI: usize = 500;

#[derive(Default)]
pub struct DiagnosticsStore {
    // uri -> (stamp version the accepted set was computed against, entries)
    entries: DashMap<String, (Option<i64>, Vec<DiagnosticEntry>)>,
    max_per_uri: AtomicUsize,
}

impl DiagnosticsStore {
    pub fn new() -> Self {
        Self::with_limit(DEFAULT_MAX_PER_URI)
    }

    pub fn with_limit(max_per_uri: usize) -> Self {
        Self {
            entries: DashMap::new(),
            max_per_uri: AtomicUsize::new(if max_per_uri == 0 {
                DEFAULT_MAX_PER_URI
            } else {
                max_per_uri
            }),
        }
    }

    /// Store one published set unless it is version-stale. Returns
    /// whether the set was accepted. `current_version` is the document
    /// registry's version for the same URI when the document is open.
    pub fn apply(
        &self,
        uri: &str,
        version: Option<i64>,
        diagnostics: Vec<DiagnosticEntry>,
        current_version: Option<i64>,
    ) -> bool {
        if let (Some(published), Some(current)) = (version, current_version) {
            if published < current {
                return false;
            }
        }
        if let (Some(existing), Some(incoming)) = (self.entries.get(uri).and_then(|e| e.0), version)
        {
            if incoming < existing {
                return false;
            }
        }
        let limit = self.max_per_uri.load(Ordering::Relaxed);
        let mut diagnostics = diagnostics;
        if diagnostics.len() > limit {
            tracing::warn!(
                uri = %uri,
                reported = diagnostics.len(),
                kept = limit,
                "truncating diagnostics to the per-document cap"
            );
            diagnostics.truncate(limit);
        }
        self.entries.insert(uri.to_string(), (version, diagnostics));
        true
    }

    /// Replace the per-document cap at runtime (configuration reload).
    /// A zero limit restores the default cap, matching construction.
    pub fn set_limit(&self, max_per_uri: usize) {
        self.max_per_uri.store(
            if max_per_uri == 0 {
                DEFAULT_MAX_PER_URI
            } else {
                max_per_uri
            },
            Ordering::Relaxed,
        );
    }

    pub fn get(&self, uri: &str) -> Option<Vec<DiagnosticEntry>> {
        self.entries.get(uri).map(|e| e.1.clone())
    }

    /// Every tracked URI including cleared (empty) sets, sorted by
    /// URI for stable reads. Empty sets are retained deliberately:
    /// a resyncing client replays the snapshot through
    /// publishDiagnostics and needs the empty entries to clear
    /// markers it may still display for fixed files.
    pub fn snapshot(&self) -> Vec<(String, Vec<DiagnosticEntry>)> {
        let mut all: Vec<(String, Vec<DiagnosticEntry>)> = self
            .entries
            .iter()
            .map(|e| (e.key().clone(), e.value().1.clone()))
            .collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }

    pub fn clear(&self, uri: &str) {
        self.entries.remove(uri);
    }

    pub fn clear_all(&self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(message: &str) -> DiagnosticEntry {
        DiagnosticEntry {
            severity: 1,
            message: message.to_string(),
            source: None,
            code: None,
            line: 0,
            character: 0,
            end_line: 0,
            end_character: 1,
        }
    }

    #[test]
    fn parses_publish_payload_with_numeric_code() {
        let (uri, version, entries) = parse_publish(&json!({
            "uri": "file:///tmp/a.rs",
            "version": 3,
            "diagnostics": [{
                "range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 5}},
                "severity": 2,
                "message": "unused variable",
                "source": "rustc",
                "code": 42
            }]
        }));
        assert_eq!(uri, "file:///tmp/a.rs");
        assert_eq!(version, Some(3));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].severity, 2);
        assert_eq!(entries[0].code.as_deref(), Some("42"));
        assert_eq!((entries[0].line, entries[0].character), (1, 2));
    }

    #[test]
    fn stale_versioned_sets_are_dropped_unstamped_sets_accepted() {
        let store = DiagnosticsStore::new();
        assert!(store.apply("file:///tmp/a.rs", Some(5), vec![entry("new")], Some(5)));
        assert!(!store.apply("file:///tmp/a.rs", Some(3), vec![entry("stale")], Some(5)));
        assert!(store.apply("file:///tmp/a.rs", None, vec![entry("unstamped")], Some(5)));
        let got = store.get("file:///tmp/a.rs").expect("entries stored");
        assert_eq!(got[0].message, "unstamped");
    }

    #[test]
    fn sets_are_truncated_to_the_per_uri_cap() {
        let store = DiagnosticsStore::with_limit(2);
        let many = vec![entry("a"), entry("b"), entry("c")];
        assert!(store.apply("file:///tmp/a.rs", None, many, None));
        let got = store.get("file:///tmp/a.rs").expect("entries stored");
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].message, "a");
    }

    #[test]
    fn empty_sets_remain_in_the_snapshot_to_clear_stale_markers() {
        let store = DiagnosticsStore::new();
        assert!(store.apply("file:///tmp/a.rs", None, vec![entry("x")], None));
        assert_eq!(store.snapshot().len(), 1);
        assert!(store.apply("file:///tmp/a.rs", None, vec![], None));
        let snapshot = store.snapshot();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].0, "file:///tmp/a.rs");
        assert!(snapshot[0].1.is_empty());
    }
}
