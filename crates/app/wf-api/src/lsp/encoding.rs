//! Position-encoding translation for sessions whose language server
//! negotiated `utf-8`.
//!
//! The editor counts UTF-16 code units; a utf-8 server counts UTF-8
//! bytes per line. Translation therefore needs the document text for
//! the line being referenced, which the session's document registry
//! supplies through the `text_of` callback (keyed by browser-facing
//! `wf://` URI). The walk tracks the owning document URI from
//! `uri`, `textDocument.uri`, uri-shaped map keys (workspace edits),
//! and a caller-provided fallback (the request's document). Points
//! whose document text is unavailable pass through unchanged with a
//! debug log: the server remains authoritative and a missed
//! conversion degrades one position instead of failing the message.
//!
//! Only used when the negotiated encoding is `utf-8`; the default
//! utf-16 path skips translation entirely.

use serde_json::{Map, Value};
use wf_lsp::position;

fn point_of(value: &Value) -> Option<(usize, usize)> {
    let line = value.get("line")?.as_u64()? as usize;
    let character = value.get("character")?.as_u64()? as usize;
    Some((line, character))
}

fn convert_point(
    point: &Value,
    text: Option<&str>,
    to_server: bool,
) -> Option<Value> {
    let (line, character) = point_of(point)?;
    let text = text?;
    let converted = if to_server {
        position::utf16_character_to_utf8_character(text, line, character)?
    } else {
        position::utf8_character_to_utf16_character(text, line, character)?
    };
    Some(serde_json::json!({"line": line, "character": converted}))
}

fn is_range_key(key: &str) -> bool {
    matches!(
        key,
        "range" | "selectionRange" | "targetRange" | "targetSelectionRange"
    )
}

fn is_uri_key(key: &str) -> bool {
    key.contains("://")
}

/// Document URI declared directly on this object, if any. Covers
/// `{"uri": ...}`, `{"textDocument": {"uri": ...}}`, and location
/// objects uniformly.
fn declared_uri(map: &Map<String, Value>) -> Option<String> {
    if let Some(uri) = map.get("uri").and_then(Value::as_str) {
        return Some(uri.to_string());
    }
    map.get("textDocument")
        .and_then(|td| td.get("uri"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn translate_node(
    value: &Value,
    context_uri: Option<&str>,
    to_server: bool,
    text_of: &dyn Fn(&str) -> Option<String>,
) -> Value {
    match value {
        Value::Object(map) => {
            let declared = declared_uri(map);
            let context = declared.as_deref().or(context_uri);
            let text = context.and_then(|uri| text_of(uri));
            let mut out = Map::with_capacity(map.len());
            for (key, child) in map {
                let child_context = if is_uri_key(key) {
                    Some(key.as_str())
                } else {
                    context
                };
                let translated = if key == "position" {
                    convert_point(child, text.as_deref(), to_server)
                        .unwrap_or_else(|| translate_node(child, child_context, to_server, text_of))
                } else if is_range_key(key) && child.is_object() {
                    // Range objects carry start/end points; convert both
                    // against the same document line set.
                    let mut range_out = Map::with_capacity(2);
                    if let Some(range_map) = child.as_object() {
                        for (rk, rv) in range_map {
                            if rk == "start" || rk == "end" {
                                range_out.insert(
                                    rk.clone(),
                                    convert_point(rv, text.as_deref(), to_server)
                                        .unwrap_or_else(|| rv.clone()),
                                );
                            } else {
                                range_out.insert(rk.clone(), rv.clone());
                            }
                        }
                    }
                    Value::Object(range_out)
                } else {
                    translate_node(child, child_context, to_server, text_of)
                };
                out.insert(key.clone(), translated);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| translate_node(item, context_uri, to_server, text_of))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Convert editor (UTF-16) positions in a client-to-server value to
/// UTF-8 byte columns. `text_of` resolves browser-facing document
/// URIs — call before URI rewriting while values still carry `wf://`.
pub fn translate_to_server(
    value: &Value,
    text_of: &dyn Fn(&str) -> Option<String>,
) -> Value {
    translate_node(value, None, true, text_of)
}

/// Convert server (UTF-8) positions in a server-to-client value back
/// to UTF-16 columns. Call after URI rewriting so document URIs are
/// already in browser form; `fallback_uri` covers result items that
/// carry no URI of their own (inlay hints, edits under a request).
pub fn translate_to_client(
    value: &Value,
    fallback_uri: Option<&str>,
    text_of: &dyn Fn(&str) -> Option<String>,
) -> Value {
    translate_node(value, fallback_uri, false, text_of)
}

/// The document URI a client message refers to, for fallback context.
pub fn document_uri_of(value: &Value) -> Option<String> {
    let map = value.as_object()?;
    declared_uri(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;

    fn texts() -> HashMap<String, String> {
        let mut map = HashMap::new();
        map.insert(
            "wf://work/src/main.rs".to_string(),
            "fn main() {}\nlet s = \"a😀b\";".to_string(),
        );
        map
    }

    #[test]
    fn request_position_converts_utf16_to_utf8_bytes() {
        let map = texts();
        let text_of = |uri: &str| map.get(uri).cloned();
        // Line 1: `let s = "a😀b";` — 'b' is UTF-16 column 12, byte 14.
        let params = json!({
            "textDocument": {"uri": "wf://work/src/main.rs"},
            "position": {"line": 1, "character": 12}
        });
        let out = translate_to_server(&params, &text_of);
        assert_eq!(out["position"], json!({"line": 1, "character": 14}));
    }

    #[test]
    fn didchange_ranges_use_the_pre_change_text() {
        let map = texts();
        let text_of = |uri: &str| map.get(uri).cloned();
        let params = json!({
            "textDocument": {"uri": "wf://work/src/main.rs", "version": 2},
            "contentChanges": [{
                "range": {"start": {"line": 1, "character": 12}, "end": {"line": 1, "character": 13}},
                "text": "x"
            }]
        });
        let out = translate_to_server(&params, &text_of);
        let change = &out["contentChanges"][0];
        assert_eq!(change["range"]["start"]["character"], json!(14));
        assert_eq!(change["range"]["end"]["character"], json!(15));
    }

    #[test]
    fn result_locations_convert_with_their_own_uri() {
        let map = texts();
        let text_of = |uri: &str| map.get(uri).cloned();
        let result = json!([{
            "uri": "wf://work/src/main.rs",
            "range": {"start": {"line": 1, "character": 14}, "end": {"line": 1, "character": 15}}
        }]);
        let out = translate_to_client(&result, None, &text_of);
        assert_eq!(out[0]["range"]["start"]["character"], json!(12));
        assert_eq!(out[0]["range"]["end"]["character"], json!(13));
    }

    #[test]
    fn fallback_uri_covers_items_without_uri() {
        let map = texts();
        let text_of = |uri: &str| map.get(uri).cloned();
        let result = json!([{"position": {"line": 1, "character": 14}, "label": ": i32"}]);
        let out = translate_to_client(&result, Some("wf://work/src/main.rs"), &text_of);
        assert_eq!(out[0]["position"]["character"], json!(12));
    }

    #[test]
    fn unknown_documents_pass_through_unchanged() {
        let text_of = |_uri: &str| None;
        let params = json!({
            "textDocument": {"uri": "wf://work/src/other.rs"},
            "position": {"line": 0, "character": 5}
        });
        assert_eq!(translate_to_server(&params, &text_of), params);
    }
}
