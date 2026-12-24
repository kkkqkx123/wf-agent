//! URI translation between the browser and the language server.
//!
//! The browser never learns the server's absolute paths: documents are
//! addressed as `wf://work/<workspace-relative path>`. Outgoing values
//! rewrite those URIs to real `file://` URIs under the session root
//! (rejecting `..` escapes), incoming values rewrite `file://` URIs
//! under the root back to the `wf://` form. URIs outside the root pass
//! through untouched; the frontend simply cannot open them.

use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value};

/// Scheme prefix every browser-facing document URI carries.
pub const WF_URI_PREFIX: &str = "wf://work/";

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~')
}

/// Percent-encode one path segment (everything except unreserved bytes).
pub fn percent_encode_segment(segment: &str) -> String {
    let mut out = String::new();
    for &byte in segment.as_bytes() {
        if is_unreserved(byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Encode a workspace-relative POSIX path into a `wf://` URI.
pub fn wf_uri_for_rel(rel_path: &str) -> String {
    let encoded: Vec<String> = rel_path
        .split('/')
        .filter(|seg| !seg.is_empty())
        .map(percent_encode_segment)
        .collect();
    format!("{WF_URI_PREFIX}{}", encoded.join("/"))
}

/// Decode a `wf://` URI back to its workspace-relative path. Returns
/// `None` for foreign schemes and for paths containing `..` or absolute
/// segments, which must never escape the session root.
pub fn rel_path_from_wf_uri(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix(WF_URI_PREFIX)?;
    let decoded = percent_decode(rest);
    let mut segments: Vec<&str> = Vec::new();
    for segment in decoded.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return None;
        }
        segments.push(segment);
    }
    Some(segments.join("/"))
}

/// Absolute local path for a `wf://` URI under `root`.
pub fn path_from_wf_uri(uri: &str, root: &Path) -> Option<PathBuf> {
    let rel = rel_path_from_wf_uri(uri)?;
    let joined = root.join(&rel);
    // Defense in depth: the joined path must stay under the root even
    // if a decoded segment smuggles a separator past the checks above.
    let root_normalized = normalize(root);
    let joined_normalized = normalize(&joined);
    if joined_normalized.starts_with(&root_normalized) {
        Some(joined)
    } else {
        None
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `file://` URI for an absolute local path, percent-encoding each
/// segment so spaces and non-ASCII names survive the round trip.
pub fn file_uri_for_path(path: &Path) -> String {
    let mut out = String::from("file://");
    let text = path.to_string_lossy().replace('\\', "/");
    for (idx, segment) in text.split('/').enumerate() {
        if idx > 0 {
            out.push('/');
        }
        out.push_str(&percent_encode_segment(segment));
    }
    out
}

/// Local path for a `file://` URI (percent-decoded). `None` for other
/// schemes.
pub fn path_from_file_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let decoded = percent_decode(rest);
    // file:///abs/path -> /abs/path ; file://host/abs is not produced by
    // language servers in this deployment and is treated as a path.
    Some(PathBuf::from(decoded))
}

fn rewrite_outgoing_value(key: &str, value: &Value, root: &Path) -> Option<Value> {
    match key {
        "uri" => {
            let text = value.as_str()?;
            if text.starts_with(WF_URI_PREFIX) {
                let path = path_from_wf_uri(text, root)?;
                Some(Value::String(file_uri_for_path(&path)))
            } else {
                Some(value.clone())
            }
        }
        "rootUri" => Some(Value::String(file_uri_for_path(root))),
        "workspaceFolders" => Some(serde_json::json!([{
            "uri": file_uri_for_path(root),
            "name": root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "workspace".to_string())
        }])),
        _ => None,
    }
}

fn rewrite_outgoing(node: &Value, root: &Path) -> Value {
    match node {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (key, value) in map {
                if let Some(rewritten) = rewrite_outgoing_value(key, value, root) {
                    out.insert(key.clone(), rewritten);
                } else {
                    out.insert(key.clone(), rewrite_outgoing(value, root));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| rewrite_outgoing(item, root))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Rewrite every `wf://` URI in a client-to-server value to a `file://`
/// URI under `root`, and pin `rootUri`/`workspaceFolders` to the
/// session root. Document URIs that fail validation pass through
/// unchanged so the server stays the authority on rejecting them.
pub fn rewrite_to_server(value: &Value, root: &Path) -> Value {
    rewrite_outgoing(value, root)
}

fn rewrite_incoming_value(key: &str, value: &Value, root: &Path) -> Option<Value> {
    if key != "uri" {
        return None;
    }
    let text = value.as_str()?;
    let path = path_from_file_uri(text)?;
    let rel = path.strip_prefix(root).ok()?;
    let rel_text = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/");
    Some(Value::String(wf_uri_for_rel(&rel_text)))
}

fn rewrite_incoming(node: &Value, root: &Path) -> Value {
    match node {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (key, value) in map {
                if let Some(rewritten) = rewrite_incoming_value(key, value, root) {
                    out.insert(key.clone(), rewritten);
                } else {
                    out.insert(key.clone(), rewrite_incoming(value, root));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| rewrite_incoming(item, root))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Rewrite every `file://` URI under `root` in a server-to-client value
/// back to the `wf://` form.
pub fn rewrite_to_client(value: &Value, root: &Path) -> Value {
    rewrite_incoming(value, root)
}

/// Pin the position encoding negotiation to the given offer list,
/// creating the nested capability objects when the client omitted
/// them. Callers pass the server entry's offered encodings (always
/// containing utf-16); translation activates only if the server
/// actually selects utf-8.
pub fn apply_position_encodings(params: &mut Value, offered: &[String]) {
    if params.get("capabilities").is_none() {
        params["capabilities"] = serde_json::json!({});
    }
    if params.pointer("/capabilities/general").is_none() {
        params["capabilities"]["general"] = serde_json::json!({});
    }
    if let Some(map) = params
        .pointer_mut("/capabilities/general")
        .and_then(Value::as_object_mut)
    {
        map.insert(
            "positionEncodings".to_string(),
            Value::Array(
                offered
                    .iter()
                    .map(|e| Value::String(e.clone()))
                    .collect(),
            ),
        );
    }
}

/// Force the position encoding negotiation to UTF-16 (Monaco counts
/// UTF-16 units, matching the LSP default) whatever the client offered.
pub fn force_utf16_capabilities(params: &mut Value) {
    apply_position_encodings(params, &["utf-16".to_string()]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wf_uri_round_trips_relative_paths_with_spaces() {
        let uri = wf_uri_for_rel("src/my file.rs");
        assert_eq!(uri, "wf://work/src/my%20file.rs");
        assert_eq!(
            rel_path_from_wf_uri(&uri).as_deref(),
            Some("src/my file.rs")
        );
    }

    #[test]
    fn dotdot_escape_is_rejected() {
        assert_eq!(rel_path_from_wf_uri("wf://work/../etc/passwd"), None);
        assert_eq!(rel_path_from_wf_uri("wf://work/%2e%2e/etc/passwd"), None);
        assert!(path_from_wf_uri("wf://work/../../etc", Path::new("/repo")).is_none());
    }

    #[test]
    fn outgoing_rewrite_pins_root_and_translates_document_uris() {
        let root = Path::new("/repo");
        let rewritten = rewrite_to_server(
            &json!({
                "rootUri": "wf://work/",
                "workspaceFolders": [{"uri": "wf://work/", "name": "x"}],
                "textDocument": {"uri": "wf://work/src/main.rs"}
            }),
            root,
        );
        assert_eq!(rewritten["rootUri"], json!("file:///repo"));
        assert_eq!(
            rewritten["workspaceFolders"][0]["uri"],
            json!("file:///repo")
        );
        assert_eq!(
            rewritten["textDocument"]["uri"],
            json!("file:///repo/src/main.rs")
        );
    }

    #[test]
    fn incoming_rewrite_only_touches_uris_under_root() {
        let root = Path::new("/repo");
        let rewritten = rewrite_to_client(
            &json!([
                {"uri": "file:///repo/src/main.rs"},
                {"uri": "file:///elsewhere/x.rs"},
                {"uri": "wf://work/keep.rs"}
            ]),
            root,
        );
        assert_eq!(rewritten[0]["uri"], json!("wf://work/src/main.rs"));
        assert_eq!(rewritten[1]["uri"], json!("file:///elsewhere/x.rs"));
        assert_eq!(rewritten[2]["uri"], json!("wf://work/keep.rs"));
    }

    #[test]
    fn utf16_capabilities_are_forced() {
        let mut params = json!({"capabilities": {"general": {"positionEncodings": ["utf-8"]}}});
        force_utf16_capabilities(&mut params);
        assert_eq!(
            params["capabilities"]["general"]["positionEncodings"],
            json!(["utf-16"])
        );
        let mut bare = json!({});
        force_utf16_capabilities(&mut bare);
        assert_eq!(
            bare["capabilities"]["general"]["positionEncodings"],
            json!(["utf-16"])
        );
    }
}
