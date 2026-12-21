//! Runtime context declarations delivered as tail user messages.
//!
//! Operational runtime state (environment, static skill and workflow
//! lists, skill metadata, MCP summary) never enters the stable system
//! header. The first declaration in a conversation is a locked
//! baseline: it is never rewritten or re-emitted. Later changes are
//! delivered as delta notices against the latest notified state, so
//! a session resumed on another host reads as baseline plus change
//! notices rather than two competing full declarations. Historical
//! declarations stay in place, so changes never rewrite the system
//! prefix and need no confirmation. Volatile per-request context
//! (time, todo, pinned files) is a different channel and stays
//! rebuilt per request outside stored history.

use std::collections::HashMap;

use serde_json::Value;

use super::prompt_update::prompt_header_hash;

/// Marker for runtime context declaration messages.
pub const RUNTIME_CONTEXT_MESSAGE_TYPE: &str = "runtime_context";

/// Metadata key carrying the per-section fingerprint map on a runtime
/// declaration message.
pub const RUNTIME_SECTIONS_METADATA_KEY: &str = "runtime_sections";

/// Metadata key carrying per-section entry lists on a runtime
/// declaration message. Entries are the delta unit for change
/// notices: list-like sections notify only added and removed
/// entries instead of re-emitting the full section.
pub const RUNTIME_ENTRIES_METADATA_KEY: &str = "runtime_entries";

/// One rendered runtime section. Content is already wrapped with its
/// section tags. Entries carry the section's item lines for list-like
/// sections (skills, workflows, MCP) or field lines for the
/// environment, and are the unit later delta notices diff against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSection {
    pub key: String,
    pub content: String,
    pub entries: Vec<String>,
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

    /// Per-section entry lists keyed by section name.
    pub fn entries_map(&self) -> HashMap<String, Vec<String>> {
        self.sections
            .iter()
            .map(|section| (section.key.clone(), section.entries.clone()))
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
            "Runtime context declared at this task boundary. This declaration is the locked baseline for this conversation; later changes arrive as delta notices and do not replace it:\n\n{body}"
        ))
    }

    /// Delta notice for a conversation whose latest runtime
    /// declaration carries `previous` fingerprints and, when
    /// available, `previous_entries`. Returns `None` when nothing
    /// changed. The locked baseline is never re-emitted: changed
    /// list-like sections notify only added and removed entries,
    /// the environment notifies only changed fields with their new
    /// values, and removed sections state that the old declaration
    /// is no longer valid. Without previous entries (legacy
    /// declarations) a changed section falls back to its full new
    /// content exactly once.
    pub fn render_update(
        &self,
        previous: &HashMap<String, String>,
        previous_entries: Option<&HashMap<String, Vec<String>>>,
    ) -> Option<String> {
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
        let mut out = String::from(
            "Runtime context notice: the initial runtime declaration remains the baseline for this conversation. The following sections changed since the last notice and are superseded for execution from this point; historical references to their previous values remain historical.",
        );
        if !superseded_keys.is_empty() {
            out.push_str(&format!(
                " Superseded sections: {}.",
                superseded_keys.join(", ")
            ));
        }
        let mut blocks: Vec<String> = Vec::new();
        for section in &self.sections {
            if changed_keys.contains(&section.key) || added_keys.contains(&section.key) {
                blocks.push(delta_block(section, previous_entries));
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

/// Delta block for one changed or added section. Falls back to the
/// full section content when no previous entries are available to
/// diff against, or when the entry diff is empty despite a content
/// change (formatting-only drift).
fn delta_block(
    section: &RuntimeSection,
    previous_entries: Option<&HashMap<String, Vec<String>>>,
) -> String {
    let Some(previous_map) = previous_entries else {
        return section.content.clone();
    };
    let previous: &[String] = previous_map
        .get(&section.key)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if section.key == "environment" {
        return environment_delta_block(section, previous);
    }
    let added: Vec<&String> = section
        .entries
        .iter()
        .filter(|entry| !previous.contains(entry))
        .collect();
    let removed: Vec<&String> = previous
        .iter()
        .filter(|entry| !section.entries.contains(entry))
        .collect();
    if added.is_empty() && removed.is_empty() {
        return section.content.clone();
    }
    let mut lines: Vec<String> = Vec::new();
    if !added.is_empty() {
        lines.push("Added:".to_string());
        lines.extend(added.iter().map(|entry| entry.to_string()));
    }
    if !removed.is_empty() {
        lines.push("Removed:".to_string());
        lines.extend(removed.iter().map(|entry| entry.to_string()));
    }
    format!(
        "<{}>\n{}\n</{}>",
        section.key,
        lines.join("\n"),
        section.key
    )
}

/// Field-level delta for the environment section: only changed
/// fields appear, as `Field: old -> new`. A platform or working
/// directory change is called out as an execution substrate change.
fn environment_delta_block(section: &RuntimeSection, previous: &[String]) -> String {
    fn field_value<'a>(entries: &'a [String], field: &str) -> Option<&'a str> {
        entries.iter().find_map(|entry| {
            let (name, value) = entry.split_once(':')?;
            (name.trim() == field).then(|| value.trim())
        })
    }
    let mut lines: Vec<String> = Vec::new();
    let mut substrate_changed = false;
    for entry in &section.entries {
        let Some((name, _)) = entry.split_once(':') else {
            continue;
        };
        let name = name.trim();
        let current = field_value(&section.entries, name).unwrap_or_default();
        match field_value(previous, name) {
            Some(old) if old == current => {}
            Some(old) => {
                if name == "Platform" || name == "Working directory" {
                    substrate_changed = true;
                }
                lines.push(format!("{name}: {old} -> {current}"));
            }
            None => lines.push(entry.clone()),
        }
    }
    for entry in previous {
        let Some((name, old)) = entry.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if field_value(&section.entries, name).is_none() {
            lines.push(format!("{name}: {} -> unavailable", old.trim()));
        }
    }
    if substrate_changed {
        lines.insert(
            0,
            "Execution substrate changed; treat earlier platform and path references as historical.".to_string(),
        );
    }
    if lines.is_empty() {
        return section.content.clone();
    }
    format!(
        "<{}>\n{}\n</{}>",
        section.key,
        lines.join("\n"),
        section.key
    )
}

/// Render one runtime declaration as a marked user message. The
/// per-section fingerprints and entry lists ride in metadata so the
/// next boundary can diff against them.
pub fn runtime_context_message(
    content: String,
    fingerprints: &HashMap<String, String>,
    entries: &HashMap<String, Vec<String>>,
) -> wf_types::message::Message {
    let mut message = wf_types::message::Message::user_text(content);
    let object = fingerprints
        .iter()
        .map(|(key, value)| (key.clone(), Value::String(value.clone())))
        .collect();
    let entries_object = entries
        .iter()
        .map(|(key, values)| {
            (
                key.clone(),
                Value::Array(
                    values
                        .iter()
                        .map(|value| Value::String(value.clone()))
                        .collect(),
                ),
            )
        })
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
        (
            RUNTIME_ENTRIES_METADATA_KEY.to_string(),
            Value::Object(entries_object),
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

/// Entry lists recorded on a runtime declaration message. `None`
/// for declarations written before entries were recorded.
fn runtime_context_entries(
    msg: &wf_types::message::Message,
) -> Option<HashMap<String, Vec<String>>> {
    if !is_runtime_context_message(msg) {
        return None;
    }
    let object = msg
        .metadata
        .as_ref()?
        .get(RUNTIME_ENTRIES_METADATA_KEY)?
        .as_object()?;
    Some(
        object
            .iter()
            .filter_map(|(key, value)| {
                let items = value.as_array()?;
                let entries: Vec<String> = items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect();
                Some((key.clone(), entries))
            })
            .collect(),
    )
}

/// Latest runtime declaration: its fingerprints plus its entry lists
/// when recorded (legacy declarations yield `None` entries).
fn last_runtime_declaration(
    conversation: &[wf_types::message::Message],
) -> Option<(
    HashMap<String, String>,
    Option<HashMap<String, Vec<String>>>,
)> {
    let message = conversation
        .iter()
        .rev()
        .find(|message| is_runtime_context_message(message))?;
    let fingerprints = runtime_context_sections(message)?;
    let entries = runtime_context_entries(message);
    Some((fingerprints, entries))
}

/// Append a runtime declaration to the conversation when the current
/// runtime context differs from the latest declaration. Unchanged
/// assemblies append nothing; the first assembly declares everything.
pub fn apply_runtime_context(
    conversation: &mut Vec<wf_types::message::Message>,
    runtime: &RuntimeContext,
) -> bool {
    let current = runtime.fingerprints();
    let current_entries = runtime.entries_map();
    let Some((previous, previous_entries)) = last_runtime_declaration(conversation) else {
        let Some(text) = runtime.render_initial() else {
            return false;
        };
        conversation.push(runtime_context_message(text, &current, &current_entries));
        return true;
    };
    let Some(text) = runtime.render_update(&previous, previous_entries.as_ref()) else {
        return false;
    };
    conversation.push(runtime_context_message(text, &current, &current_entries));
    true
}
