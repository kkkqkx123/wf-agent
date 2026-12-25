//! Per-execution taint tracking for sensitive reads.
//!
//! A call that reads a sensitive source (a Denied-level file, a sensitive
//! shell read, or a sensitive resource URI) taints the execution. The
//! approval coordinator consumes the taint in two ways: outward calls
//! (Network / Mcp / Execute, plus `memory_remember`) that would otherwise
//! auto-approve are escalated to Ask with the label sources attached, and
//! outward parameters carrying content captured from a sensitive read
//! (in plain, base64, URL-encoded or hex form) are denied outright.
//!
//! Labels carry provenance only (tool + path/URI), never file content.
//! Captured content lines stay in memory for the canary scan and are never
//! persisted, logged or emitted as events. Trackers live in a
//! process-wide registry keyed by execution id (the same lifetime shape
//! as grant memory) and are dropped with `clear_taint_for_execution`.

use std::sync::{Arc, Mutex};

use base64::Engine as _;
use serde_json::Value;

use wf_types::tool::file_permission::{FilePermissionLevel, FilePermissionSettings};
use wf_types::tool::ToolRiskLevel;

use super::file_policy::{extract_file_paths, extract_shell_file_paths, file_permission_level};

/// Maximum retained labels per execution.
pub const MAX_LABELS: usize = 64;
/// Maximum retained canary content lines per execution.
pub const MAX_CONTENTS: usize = 32;
/// Detail (path or URI) truncation, in characters.
pub const DETAIL_MAX_CHARS: usize = 200;
/// Single canary line truncation, in characters.
pub const CONTENT_MAX_CHARS: usize = 256;
/// Minimum line length captured as canary content; shorter lines are too
/// generic to deny an outward call over.
const MIN_CANARY_CHARS: usize = 8;

/// One taint provenance label: which tool read what, and when.
#[derive(Debug, Clone, PartialEq)]
pub struct TaintLabel {
    pub tool: String,
    pub detail: String,
    pub at_ms: i64,
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// In-memory taint state for one execution.
#[derive(Debug, Default)]
pub struct TaintTracker {
    labels: Mutex<Vec<TaintLabel>>,
    contents: Mutex<Vec<String>>,
}

impl TaintTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one sensitive-read label, deduplicated by (tool, detail)
    /// and capped at [`MAX_LABELS`].
    pub fn mark(&self, tool: &str, detail: &str) {
        let detail = truncate_chars(detail, DETAIL_MAX_CHARS);
        let Ok(mut labels) = self.labels.lock() else {
            return;
        };
        if labels.len() >= MAX_LABELS {
            return;
        }
        if labels.iter().any(|l| l.tool == tool && l.detail == detail) {
            return;
        }
        labels.push(TaintLabel {
            tool: tool.to_string(),
            detail,
            at_ms: now_ms(),
        });
    }

    /// Capture canary lines from sensitive-read output. Only lines of at
    /// least [`MIN_CANARY_CHARS`] characters are kept (truncated to
    /// [`CONTENT_MAX_CHARS`]), deduplicated and capped.
    pub fn record_contents(&self, text: &str) {
        let Ok(mut contents) = self.contents.lock() else {
            return;
        };
        for line in text.lines() {
            if contents.len() >= MAX_CONTENTS {
                return;
            }
            let line = line.trim();
            if line.chars().count() < MIN_CANARY_CHARS {
                continue;
            }
            let entry = truncate_chars(line, CONTENT_MAX_CHARS);
            if !contents.contains(&entry) {
                contents.push(entry);
            }
        }
    }

    pub fn is_tainted(&self) -> bool {
        self.labels.lock().map(|l| !l.is_empty()).unwrap_or(false)
    }

    pub fn label_count(&self) -> usize {
        self.labels.lock().map(|l| l.len()).unwrap_or(0)
    }

    pub fn labels(&self) -> Vec<TaintLabel> {
        self.labels.lock().map(|l| l.clone()).unwrap_or_default()
    }

    /// Human-readable provenance list for approval requests
    /// (`tool:detail` per label, in recording order).
    pub fn snapshot_sources(&self) -> Vec<String> {
        match self.labels.lock() {
            Ok(labels) => labels
                .iter()
                .map(|l| format!("{}:{}", l.tool, l.detail))
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Whether any string parameter value contains a captured content
    /// line in plain, base64, URL-encoded or hex form.
    pub fn contains_canary(&self, parameters: &Value) -> bool {
        let Ok(contents) = self.contents.lock() else {
            return false;
        };
        if contents.is_empty() {
            return false;
        }
        let mut texts = Vec::new();
        collect_strings(parameters, &mut texts);
        for entry in contents.iter() {
            let forms = [
                entry.clone(),
                base64::engine::general_purpose::STANDARD.encode(entry.as_bytes()),
                url_encode(entry),
                hex_encode(entry.as_bytes()),
            ];
            if texts.iter().any(|t| forms.iter().any(|f| t.contains(f))) {
                return true;
            }
        }
        false
    }
}

fn collect_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => out.push(text.clone()),
        Value::Array(items) => {
            for item in items {
                collect_strings(item, out);
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                collect_strings(item, out);
            }
        }
        _ => {}
    }
}

fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

static TRACKERS: std::sync::LazyLock<dashmap::DashMap<String, Arc<TaintTracker>>> =
    std::sync::LazyLock::new(dashmap::DashMap::new);

/// The shared tracker for one execution, created on first use. Engines
/// inject it into every tool context of the execution, so labels recorded
/// by tool execution are visible to later approval decisions of the same
/// execution and never leak into another.
pub fn taint_for_execution(execution_id: &str) -> Arc<TaintTracker> {
    TRACKERS
        .entry(execution_id.to_string())
        .or_insert_with(|| Arc::new(TaintTracker::new()))
        .clone()
}

/// The existing tracker for one execution, without creating one.
pub fn existing_taint(execution_id: &str) -> Option<Arc<TaintTracker>> {
    TRACKERS.get(execution_id).map(|e| e.clone())
}

/// Provenance snapshot for approval requests; empty when the execution
/// has no tracker or no labels.
pub fn taint_sources_for_execution(execution_id: &str) -> Vec<String> {
    existing_taint(execution_id)
        .map(|tracker| tracker.snapshot_sources())
        .unwrap_or_default()
}

/// Drop one execution's tracker (session release).
pub fn clear_taint_for_execution(execution_id: &str) {
    TRACKERS.remove(execution_id);
}

/// URI path/query components marking a resource read as sensitive.
const SENSITIVE_URI_COMPONENTS: &[&str] = &["secret", "secrets", "credential", "credentials"];

fn uri_is_sensitive(uri: &str) -> bool {
    // A `.env` segment survives dot-splitting only as a whole segment, so
    // check segments before splitting them further.
    for segment in uri.split(['/', '?', '&', '=', ':']) {
        let segment = segment.trim();
        let lower = segment.to_ascii_lowercase();
        if lower == ".env" || lower.starts_with(".env.") || lower.starts_with(".env?") {
            return true;
        }
        for part in lower.split('.') {
            if part == "config" || SENSITIVE_URI_COMPONENTS.contains(&part) {
                return true;
            }
        }
    }
    false
}

fn is_denied_read(path: &str, settings: &FilePermissionSettings) -> bool {
    file_permission_level(path, settings) == FilePermissionLevel::Denied
}

fn result_text(result: &Value) -> String {
    match result {
        Value::String(text) => text.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// Derive taint marks from one successful tool call and record them (with
/// canary content) on the tracker. This is the single marking point: it
/// runs after execution in the registry dispatch, so file tools, shell
/// reads and MCP resource reads all mark through one path, and marks only
/// ever affect later calls.
pub fn mark_from_call(
    tracker: &TaintTracker,
    tool_name: &str,
    risk_level: Option<ToolRiskLevel>,
    parameters: &Value,
    result: Option<&Value>,
) {
    let settings = FilePermissionSettings::default_rules();
    let mut sensitive: Vec<String> = Vec::new();

    if let Some(command) = parameters.get("command").and_then(|v| v.as_str()) {
        let (reads, _writes) = extract_shell_file_paths(command);
        for path in reads {
            if is_denied_read(&path, &settings) && !sensitive.contains(&path) {
                sensitive.push(path);
            }
        }
    } else if risk_level != Some(ToolRiskLevel::Write) {
        for path in extract_file_paths(parameters) {
            if is_denied_read(&path, &settings) && !sensitive.contains(&path) {
                sensitive.push(path);
            }
        }
    }

    if let Some(uri) = parameters
        .get("uri")
        .or_else(|| parameters.get("url"))
        .and_then(|v| v.as_str())
    {
        if uri_is_sensitive(uri) {
            let detail = truncate_chars(uri, DETAIL_MAX_CHARS);
            if !sensitive.iter().any(|p| p == &detail) {
                sensitive.push(detail);
            }
        }
    }

    if sensitive.is_empty() {
        return;
    }
    for path in &sensitive {
        tracker.mark(tool_name, path);
    }
    if let Some(result) = result {
        tracker.record_contents(&result_text(result));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_deduplicate_and_cap() {
        let tracker = TaintTracker::new();
        tracker.mark("read_file", ".env");
        tracker.mark("read_file", ".env");
        tracker.mark("read_file", "secrets/key.pem");
        assert_eq!(tracker.label_count(), 2);
        assert_eq!(
            tracker.snapshot_sources(),
            vec![
                "read_file:.env".to_string(),
                "read_file:secrets/key.pem".to_string()
            ]
        );
        for i in 0..MAX_LABELS {
            tracker.mark("read_file", &format!("file-{i}"));
        }
        assert_eq!(tracker.label_count(), MAX_LABELS);
    }

    #[test]
    fn detail_is_truncated() {
        let tracker = TaintTracker::new();
        tracker.mark("read_file", &"x".repeat(500));
        let labels = tracker.labels();
        assert_eq!(labels[0].detail.chars().count(), DETAIL_MAX_CHARS);
    }

    #[test]
    fn canary_matches_plain_base64_url_and_hex() {
        let tracker = TaintTracker::new();
        tracker.record_contents("API_KEY=sk-live-1234567890\nshort\n");
        // Short lines are not captured.
        assert!(!tracker.contains_canary(&serde_json::json!({"x": "short"})));
        let line = "API_KEY=sk-live-1234567890";
        assert!(tracker.contains_canary(&serde_json::json!({"x": format!("data {line} end")})));
        let b64 = base64::engine::general_purpose::STANDARD.encode(line.as_bytes());
        assert!(tracker.contains_canary(&serde_json::json!({"x": b64})));
        assert!(tracker.contains_canary(&serde_json::json!({"x": url_encode(line)})));
        assert!(tracker.contains_canary(&serde_json::json!({"x": hex_encode(line.as_bytes())})));
        assert!(!tracker.contains_canary(&serde_json::json!({"x": "perfectly benign body"})));
    }

    #[test]
    fn sensitive_read_marks_and_captures() {
        let tracker = TaintTracker::new();
        let params = serde_json::json!({"path": "/repo/.env"});
        let result = serde_json::json!("API_KEY=sk-live-1234567890\nOTHER=plain-value-1");
        mark_from_call(
            &tracker,
            "read_file",
            Some(ToolRiskLevel::ReadOnly),
            &params,
            Some(&result),
        );
        assert!(tracker.is_tainted());
        assert_eq!(tracker.label_count(), 1);
        assert!(tracker.contains_canary(&serde_json::json!({"body": "API_KEY=sk-live-1234567890"})));
    }

    #[test]
    fn benign_read_and_write_do_not_mark() {
        let tracker = TaintTracker::new();
        let params = serde_json::json!({"path": "/repo/src/main.rs"});
        let result = serde_json::json!("fn main() {}");
        mark_from_call(
            &tracker,
            "read_file",
            Some(ToolRiskLevel::ReadOnly),
            &params,
            Some(&result),
        );
        assert!(!tracker.is_tainted());
        // Writing a sensitive path is a normal editing flow, not a read.
        let write_params = serde_json::json!({"path": "/repo/.env", "content": "A=1"});
        mark_from_call(
            &tracker,
            "write_file",
            Some(ToolRiskLevel::Write),
            &write_params,
            Some(&result),
        );
        assert!(!tracker.is_tainted());
    }

    #[test]
    fn shell_sensitive_read_marks() {
        let tracker = TaintTracker::new();
        let params = serde_json::json!({"command": "cat /repo/.env"});
        mark_from_call(
            &tracker,
            "execute_command",
            Some(ToolRiskLevel::Execute),
            &params,
            Some(&serde_json::json!("SECRET=visible-value-1")),
        );
        assert!(tracker.is_tainted(), "labels: {:?}", tracker.labels());
    }

    #[test]
    fn sensitive_uri_marks() {
        let tracker = TaintTracker::new();
        let params = serde_json::json!({"uri": "postgres://db/secret/credentials"});
        mark_from_call(
            &tracker,
            "read_resource",
            Some(ToolRiskLevel::Mcp),
            &params,
            Some(&serde_json::json!("value=visible-value-1")),
        );
        assert!(tracker.is_tainted(), "labels: {:?}", tracker.labels());
    }

    #[test]
    fn execution_trackers_are_isolated_and_clearable() {
        let id = format!("taint-test-{}", wf_common::generate_id());
        let other = format!("taint-test-{}", wf_common::generate_id());
        let tracker = taint_for_execution(&id);
        tracker.mark("read_file", ".env");
        assert!(taint_sources_for_execution(&id).len() == 1);
        assert!(taint_sources_for_execution(&other).is_empty());
        clear_taint_for_execution(&id);
        assert!(taint_sources_for_execution(&id).is_empty());
    }
}
