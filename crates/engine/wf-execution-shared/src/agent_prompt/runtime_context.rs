//! Runtime context declarations delivered as tail user messages.
//!
//! Operational runtime state (environment, static skill and workflow
//! lists, skill metadata, MCP summary) never enters the stable system
//! header. It travels as append-only user-role declarations at the tail
//! of the conversation: an initial declaration lists every rendered
//! section, and a later declaration states which previous sections are
//! superseded and supplies the new content. Historical declarations
//! stay in place, so changes never rewrite the system prefix and need
//! no confirmation.

use std::collections::HashMap;

use serde_json::Value;

use super::prompt_update::prompt_header_hash;

/// Marker for runtime context declaration messages.
pub const RUNTIME_CONTEXT_MESSAGE_TYPE: &str = "runtime_context";

/// Metadata key carrying the per-section fingerprint map on a runtime
/// declaration message.
pub const RUNTIME_SECTIONS_METADATA_KEY: &str = "runtime_sections";

/// One rendered runtime section. Content is already wrapped with its
/// section tags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSection {
    pub key: String,
    pub content: String,
}

/// Rendered runtime sections for one assembly, in deterministic order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeContext {
    pub sections: Vec<RuntimeSection>,
}

impl RuntimeContext {
    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }

    /// Per-section content fingerprints keyed by section name.
    pub fn fingerprints(&self) -> HashMap<String, String> {
        self.sections
            .iter()
            .map(|section| (section.key.clone(), prompt_header_hash(&section.content)))
            .collect()
    }

    /// Declaration text for a conversation with no earlier runtime
    /// declaration. Returns `None` when there is nothing to declare.
    pub fn render_initial(&self) -> Option<String> {
        if self.sections.is_empty() {
            return None;
        }
        let body = self
            .sections
            .iter()
            .map(|section| section.content.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        Some(format!(
            "Runtime context declared at this task boundary:\n\n{body}"
        ))
    }

    /// Declaration text for a conversation whose latest runtime
    /// declaration carries `previous`. Returns `None` when nothing
    /// changed. Superseded sections are named explicitly; changed and
    /// added sections carry their new content; removed sections state
    /// that the old declaration is no longer valid.
    pub fn render_update(&self, previous: &HashMap<String, String>) -> Option<String> {
        let current = self.fingerprints();
        let mut changed_keys: Vec<String> = Vec::new();
        let mut added_keys: Vec<String> = Vec::new();
        let mut superseded_keys: Vec<String> = Vec::new();
        for section in &self.sections {
            match previous.get(&section.key) {
                Some(previous_hash) if current.get(&section.key) == Some(previous_hash) => {}
                Some(_) => {
                    changed_keys.push(section.key.clone());
                    superseded_keys.push(section.key.clone());
                }
                None => added_keys.push(section.key.clone()),
            }
        }
        let mut removed_keys: Vec<String> = previous
            .keys()
            .filter(|key| !current.contains_key(*key))
            .cloned()
            .collect();
        removed_keys.sort();
        superseded_keys.extend(removed_keys.iter().cloned());
        superseded_keys.sort();
        superseded_keys.dedup();
        if changed_keys.is_empty() && added_keys.is_empty() && removed_keys.is_empty() {
            return None;
        }
        let mut out = String::from("Runtime context updated at this task boundary.");
        if !superseded_keys.is_empty() {
            out.push_str(&format!(
                " Previous declarations of the following sections are superseded and no longer valid: {}.",
                superseded_keys.join(", ")
            ));
        }
        let mut blocks: Vec<String> = Vec::new();
        for section in &self.sections {
            if changed_keys.contains(&section.key) || added_keys.contains(&section.key) {
                blocks.push(section.content.clone());
            }
        }
        for key in &removed_keys {
            blocks.push(format!(
                "<{key}>\nUnavailable: the previously declared {key} information is no longer valid.\n</{key}>"
            ));
        }
        if !blocks.is_empty() {
            out.push_str("\n\n");
            out.push_str(&blocks.join("\n\n"));
        }
        Some(out)
    }
}

/// Render one runtime declaration as a marked user message. The
/// per-section fingerprints ride in metadata so the next boundary can
/// classify changes against them.
pub fn runtime_context_message(
    content: String,
    fingerprints: &HashMap<String, String>,
) -> wf_types::message::Message {
    let mut message = wf_types::message::Message::user_text(content);
    let object = fingerprints
        .iter()
        .map(|(key, value)| (key.clone(), Value::String(value.clone())))
        .collect();
    message.metadata = Some(HashMap::from([
        (
            "type".to_string(),
            Value::String(RUNTIME_CONTEXT_MESSAGE_TYPE.to_string()),
        ),
        (
            RUNTIME_SECTIONS_METADATA_KEY.to_string(),
            Value::Object(object),
        ),
    ]));
    message
}

/// True for runtime context declaration messages.
pub fn is_runtime_context_message(msg: &wf_types::message::Message) -> bool {
    msg.metadata
        .as_ref()
        .and_then(|meta| meta.get("type"))
        .map(|t| t == &Value::String(RUNTIME_CONTEXT_MESSAGE_TYPE.to_string()))
        .unwrap_or(false)
}

/// Fingerprints recorded on a runtime declaration message.
pub fn runtime_context_sections(
    msg: &wf_types::message::Message,
) -> Option<HashMap<String, String>> {
    if !is_runtime_context_message(msg) {
        return None;
    }
    let object = msg
        .metadata
        .as_ref()?
        .get(RUNTIME_SECTIONS_METADATA_KEY)?
        .as_object()?;
    Some(
        object
            .iter()
            .filter_map(|(key, value)| value.as_str().map(|text| (key.clone(), text.to_string())))
            .collect(),
    )
}

/// Latest runtime declaration fingerprints carried by a conversation.
pub fn last_runtime_context_sections(
    conversation: &[wf_types::message::Message],
) -> Option<HashMap<String, String>> {
    conversation.iter().rev().find_map(runtime_context_sections)
}

/// Append a runtime declaration to the conversation when the current
/// runtime context differs from the latest declaration. Unchanged
/// assemblies append nothing; the first assembly declares everything.
pub fn apply_runtime_context(
    conversation: &mut Vec<wf_types::message::Message>,
    runtime: &RuntimeContext,
) -> bool {
    let current = runtime.fingerprints();
    let Some(previous) = last_runtime_context_sections(conversation) else {
        let Some(text) = runtime.render_initial() else {
            return false;
        };
        conversation.push(runtime_context_message(text, &current));
        return true;
    };
    let Some(text) = runtime.render_update(&previous) else {
        return false;
    };
    conversation.push(runtime_context_message(text, &current));
    true
}
