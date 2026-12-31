//! Typed view of the negotiated server capabilities.
//!
//! The initialize result stays available as raw JSON for transport
//! layers, but the parts the client itself must honor — document
//! sync kind, whether savings must carry the full text, the
//! negotiated position encoding and the declared command ids — are
//! parsed once into this structure so forwarding code never has to
//! re-walk the raw value or guess at optional members. Everything
//! else (hover, completion, ...) is display surface and remains the
//! frontend's concern.

use serde_json::Value;

/// Document synchronization the server accepts, from
/// `textDocumentSync` in either its numeric or object form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncKind {
    /// `0`: the server does not want document sync at all.
    None,
    /// `1`: server wants the full text on every change.
    Full,
    /// `2`: server accepts incremental ranged changes.
    Incremental,
}

impl SyncKind {
    fn from_change_value(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_i64) {
            Some(1) => Self::Full,
            Some(2) => Self::Incremental,
            _ => Self::None,
        }
    }
}

/// Parsed negotiation outcome of one `initialize` handshake.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerCapabilities {
    /// Document sync kind the server declared.
    pub sync: SyncKind,
    /// Whether the server asked for the full text inside
    /// `textDocument/didSave` (`save.includeText`).
    pub save_include_text: bool,
    /// Negotiated position encoding name (`utf-16` unless the
    /// server selected another offered encoding).
    pub position_encoding: String,
    /// Command ids from `executeCommandProvider.commands`; empty
    /// when the server declared no command provider.
    pub execute_commands: Vec<String>,
    /// Raw capabilities object for presence checks on keys this
    /// crate does not model.
    raw: Value,
}

impl Default for ServerCapabilities {
    fn default() -> Self {
        Self {
            sync: SyncKind::None,
            save_include_text: false,
            position_encoding: "utf-16".to_string(),
            execute_commands: Vec::new(),
            raw: Value::Null,
        }
    }
}

impl ServerCapabilities {
    /// Parse from the `capabilities` member of an initialize result.
    pub fn from_capabilities(capabilities: &Value) -> Self {
        let sync_value = capabilities.get("textDocumentSync");
        let (sync, save_include_text) = match sync_value {
            Some(Value::Number(_)) => (SyncKind::from_change_value(sync_value), false),
            Some(sync_object) => {
                let include_text = sync_object
                    .get("save")
                    .and_then(|save| save.get("includeText"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                (
                    SyncKind::from_change_value(sync_object.get("change")),
                    include_text,
                )
            }
            None => (SyncKind::None, false),
        };
        let position_encoding = capabilities
            .get("positionEncoding")
            .and_then(Value::as_str)
            .unwrap_or("utf-16")
            .to_string();
        let execute_commands = capabilities
            .get("executeCommandProvider")
            .and_then(|provider| provider.get("commands"))
            .and_then(Value::as_array)
            .map(|commands| {
                commands
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Self {
            sync,
            save_include_text,
            position_encoding,
            execute_commands,
            raw: capabilities.clone(),
        }
    }

    /// Parse from a full initialize result value.
    pub fn from_initialize_result(result: &Value) -> Self {
        match result.get("capabilities") {
            Some(capabilities) => Self::from_capabilities(capabilities),
            None => Self::default(),
        }
    }

    /// Whether a top-level capability key is present with a truthy
    /// shape (`true` or an options object), matching the raw-value
    /// check transports used before this typed view existed.
    pub fn has(&self, key: &str) -> bool {
        match self.raw.get(key) {
            Some(Value::Bool(value)) => *value,
            Some(Value::Object(_)) => true,
            _ => false,
        }
    }

    /// Whether `command` may be sent as `workspace/executeCommand`:
    /// servers that declared a command list accept only those ids.
    /// A server with no declared list accepts nothing it did not
    /// announce, so the check is simply membership.
    pub fn allows_command(&self, command: &str) -> bool {
        self.execute_commands.iter().any(|id| id == command)
    }

    /// The raw capabilities object this view was parsed from.
    pub fn raw(&self) -> &Value {
        &self.raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numeric_sync_declaration_parses() {
        let caps = ServerCapabilities::from_capabilities(&json!({
            "textDocumentSync": 1,
            "hoverProvider": true,
            "executeCommandProvider": {"commands": ["a", "b"]},
        }));
        assert_eq!(caps.sync, SyncKind::Full);
        assert!(!caps.save_include_text);
        assert_eq!(caps.position_encoding, "utf-16");
        assert!(caps.has("hoverProvider"));
        assert!(!caps.has("definitionProvider"));
        assert!(caps.allows_command("b"));
        assert!(!caps.allows_command("c"));
    }

    #[test]
    fn object_sync_declaration_parses_change_and_save() {
        let caps = ServerCapabilities::from_initialize_result(&json!({
            "capabilities": {
                "textDocumentSync": {"change": 2, "save": {"includeText": true}},
                "positionEncoding": "utf-8",
                "semanticTokensProvider": {"full": true},
            }
        }));
        assert_eq!(caps.sync, SyncKind::Incremental);
        assert!(caps.save_include_text);
        assert_eq!(caps.position_encoding, "utf-8");
        assert!(caps.has("semanticTokensProvider"));
    }

    #[test]
    fn missing_capabilities_degrade_to_none_sync() {
        let caps = ServerCapabilities::from_initialize_result(&json!({}));
        assert_eq!(caps.sync, SyncKind::None);
        assert!(!caps.has("hoverProvider"));
        assert!(!caps.allows_command("anything"));
    }
}
