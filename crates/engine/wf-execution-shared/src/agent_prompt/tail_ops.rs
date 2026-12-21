use std::collections::HashMap;

use serde_json::Value;

use super::AssembledPrompt;

/// Marker for volatile dynamic-context messages. These messages are
/// rendered per request and never stored in conversation history;
/// legacy copies carried in imported history are stripped.
pub const DYNAMIC_CONTEXT_MESSAGE_TYPE: &str = "dynamic_context";
/// Marker for tool visibility tail announcements.
pub const TOOL_VISIBILITY_MESSAGE_TYPE: &str = "tool_visibility";
/// Marker for explicit tool change announcements describing declaration
/// array differences (added, removed, activated, blocked). Shares the tail
/// system-message convention with `tool_visibility`.
pub const TOOL_CHANGE_MESSAGE_TYPE: &str = "tool_change";
/// Generic incremental context note. Unlike volatile tails, these notes are
/// not required to sit at the end of the wire conversation; their purpose is
/// to explain a state change without competing for attention with the latest
/// user input.
pub const INCREMENTAL_NOTE_MESSAGE_TYPE: &str = "incremental_note";
pub const TOOL_CHANGE_NOTE_KEY: &str = "tool_change";
pub const AUTHORIZATION_NOTE_KEY: &str = "authorization";
pub const PROJECT_INSTRUCTIONS_DRIFT_NOTE_KEY: &str = "project_instructions_drift";

/// One incremental explanation attached to a round conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncrementalNote {
    /// Stable key: a fresh note with the same key replaces the old one.
    pub key: String,
    pub text: String,
    /// `true` keeps the note at the tail for changes the model must act on
    /// immediately; `false` places it next to the stable context.
    pub tail: bool,
}

impl IncrementalNote {
    pub fn inline(key: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            text: text.into(),
            tail: false,
        }
    }

    pub fn tail(key: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            text: text.into(),
            tail: true,
        }
    }
}

/// True for tail volatile messages carrying the dynamic marker.
pub fn is_incremental_note(msg: &wf_types::message::Message) -> bool {
    msg.metadata.as_ref().and_then(|meta| meta.get("type"))
        == Some(&Value::String(INCREMENTAL_NOTE_MESSAGE_TYPE.to_string()))
}

pub fn note_key(msg: &wf_types::message::Message) -> Option<&str> {
    if !is_incremental_note(msg) {
        return None;
    }
    msg.metadata
        .as_ref()?
        .get("key")
        .and_then(|value| value.as_str())
}

/// Drop stale incremental notes. `None` clears every note; a key clears only
/// that explanation so other state changes survive unchanged.
pub fn strip_incremental_notes(
    conversation: Vec<wf_types::message::Message>,
    key: Option<&str>,
) -> Vec<wf_types::message::Message> {
    conversation
        .into_iter()
        .filter(|message| {
            if !is_incremental_note(message) {
                return true;
            }
            key.is_some_and(|wanted| note_key(message) != Some(wanted))
        })
        .collect()
}

/// Render one incremental note as a marked user message.
pub fn incremental_note_message(note: &IncrementalNote) -> wf_types::message::Message {
    let mut message = wf_types::message::Message::user_text(note.text.clone());
    message.metadata = Some(HashMap::from([
        (
            "type".to_string(),
            Value::String(INCREMENTAL_NOTE_MESSAGE_TYPE.to_string()),
        ),
        ("key".to_string(), Value::String(note.key.clone())),
    ]));
    message
}

pub fn is_dynamic_context_message(msg: &wf_types::message::Message) -> bool {
    msg.metadata
        .as_ref()
        .and_then(|meta| meta.get("type"))
        .map(|t| t == &Value::String(DYNAMIC_CONTEXT_MESSAGE_TYPE.to_string()))
        .unwrap_or(false)
}

/// True for explicit tool change tail announcements.
pub fn is_tool_change_message(msg: &wf_types::message::Message) -> bool {
    note_key(msg) == Some(TOOL_CHANGE_NOTE_KEY)
        || msg
            .metadata
            .as_ref()
            .and_then(|meta| meta.get("type"))
            .map(|t| t == &Value::String(TOOL_CHANGE_MESSAGE_TYPE.to_string()))
            .unwrap_or(false)
}

/// True for tool visibility tail announcements.
pub fn is_tool_visibility_message(msg: &wf_types::message::Message) -> bool {
    msg.metadata
        .as_ref()
        .and_then(|meta| meta.get("type"))
        .map(|t| t == &Value::String(TOOL_VISIBILITY_MESSAGE_TYPE.to_string()))
        .unwrap_or(false)
}

/// Stable header exists when a non-announcement system message is present.
/// `tool_visibility`, `tool_change` and `dynamic_context` marked messages
/// never count.
///
/// Locating is owned here; wire concatenation of the located header plus
/// every announcement is owned by the gateway
/// (`wf_llm::tool::protocol::extract_system_message`).
pub fn has_stable_system_message(conversation: &[wf_types::message::Message]) -> bool {
    stable_system_index(conversation).is_some()
}

pub(crate) fn stable_system_index(conversation: &[wf_types::message::Message]) -> Option<usize> {
    conversation.iter().position(|m| {
        m.role == wf_types::message::MessageRole::System
            && !is_tool_visibility_message(m)
            && !is_incremental_note(m)
            && !is_tool_change_message(m)
            && !is_dynamic_context_message(m)
    })
}

/// Drop every volatile tail message from imported history. Fresh tails are
/// never stored, so removal is unconditional.
pub fn strip_dynamic_context_messages(
    conversation: Vec<wf_types::message::Message>,
) -> Vec<wf_types::message::Message> {
    conversation
        .into_iter()
        .filter(|m| !is_dynamic_context_message(m))
        .collect()
}

/// Tail user message carrying an explicit tool change notice. User role
/// keeps the notice next to the latest input on the wire: system messages
/// are merged into the leading system block by the gateway, while user
/// messages stay at the tail, so the system prefix keeps its byte
/// stability. Marked so stable header checks skip it and transcripts can
/// filter it.
pub fn tool_change_message(content: String) -> wf_types::message::Message {
    incremental_note_message(&IncrementalNote::tail(TOOL_CHANGE_NOTE_KEY, content))
}

/// Drop stale tool announcements (`tool_change` and `tool_visibility`)
/// from imported history so cross-instance imports never accumulate old
/// notices. Loop entry recomputes a fresh notice from the current
/// variables and target exposure after this filter.
pub fn strip_tool_announcements(
    conversation: Vec<wf_types::message::Message>,
) -> Vec<wf_types::message::Message> {
    conversation
        .into_iter()
        .filter(|m| {
            !is_tool_change_message(m) && !is_incremental_note(m) && !is_tool_visibility_message(m)
        })
        .collect()
}

/// Leading stable system message carrying the cacheable header. The
/// prompt hash rides in metadata so stored conversations and
/// checkpoints record which render governed the run.
pub fn stable_system_message(content: String) -> wf_types::message::Message {
    let mut message = wf_types::message::Message::system_text(content);
    super::prompt_update::stamp_prompt_hash(&mut message);
    message
}

/// Independent volatile tail message: user role so dynamic state reads as the
/// latest round user context, marked so stable checks and transcripts skip it.
/// Rendered per request and never stored in conversation history.
pub fn dynamic_context_message(content: String) -> wf_types::message::Message {
    let mut message = wf_types::message::Message::user_text(content);
    message.metadata = Some(HashMap::from([(
        "type".to_string(),
        Value::String(DYNAMIC_CONTEXT_MESSAGE_TYPE.to_string()),
    )]));
    message
}

/// Apply assembled outputs to a round conversation with the default
/// adoption behavior: the candidate header replaces an existing
/// different one. This is the historical entry; boundary-aware
/// callers use [`apply_assembled_prompt_with_adoption`].
pub fn apply_assembled_prompt(
    conversation: &mut Vec<wf_types::message::Message>,
    assembled: &AssembledPrompt,
) {
    apply_assembled_prompt_with_adoption(
        conversation,
        assembled,
        super::prompt_update::HeaderAdoption::Adopt,
    );
}

/// Apply assembled outputs to a round conversation under an explicit
/// adoption decision: insert the stable header as the leading system
/// message once, carry incremental notes at their declared position,
/// then declare runtime context when it changed. Stored notes and legacy
/// volatile tails are dropped first, so repeated assembly stays
/// idempotent. The user task message stays pure input and is never
/// mutated here; volatile context is rendered per request and never
/// lands here.
///
/// `KeepActive` leaves an existing stable header untouched (the
/// candidate is not applied this task); a conversation without one
/// still receives the candidate. `Adopt` replacing a different
/// existing header stamps the new prompt hash and carries a boundary
/// note so the model can reconcile earlier history with the new
/// instructions. `RemoveActive` drops the existing header and
/// carries the removal note instead; it is only produced for an
/// explicit removal proposal.
pub fn apply_assembled_prompt_with_adoption(
    conversation: &mut Vec<wf_types::message::Message>,
    assembled: &AssembledPrompt,
    adoption: super::prompt_update::HeaderAdoption,
) {
    let mut adoption_note: Option<IncrementalNote> = None;
    if adoption == super::prompt_update::HeaderAdoption::RemoveActive {
        if let Some(index) = stable_system_index(conversation) {
            conversation.remove(index);
            adoption_note = Some(IncrementalNote::inline(
                super::prompt_update::PROMPT_UPDATE_NOTE_KEY,
                super::prompt_update::PROMPT_UPDATE_REMOVAL_NOTE_TEXT,
            ));
        }
    } else if let Some(ref header) = assembled.stable_header {
        match stable_system_index(conversation) {
            None => {
                let mut message = stable_system_message(header.clone());
                super::prompt_update::stamp_section_fingerprints(
                    &mut message,
                    &assembled.section_fingerprints,
                );
                super::prompt_update::stamp_prompt_provenance(
                    &mut message,
                    &assembled.provenance,
                    None,
                );
                conversation.insert(0, message);
            }
            Some(index) => {
                if conversation[index].text_content() != *header
                    && adoption == super::prompt_update::HeaderAdoption::Adopt
                {
                    let previous_hash = super::prompt_update::prompt_header_hash(
                        &conversation[index].text_content(),
                    );
                    conversation[index].content =
                        wf_types::message::MessageContentValue::Text(header.clone());
                    super::prompt_update::stamp_prompt_hash(&mut conversation[index]);
                    super::prompt_update::stamp_section_fingerprints(
                        &mut conversation[index],
                        &assembled.section_fingerprints,
                    );
                    super::prompt_update::stamp_prompt_provenance(
                        &mut conversation[index],
                        &assembled.provenance,
                        Some(&previous_hash),
                    );
                    adoption_note = Some(IncrementalNote::inline(
                        super::prompt_update::PROMPT_UPDATE_NOTE_KEY,
                        super::prompt_update::PROMPT_UPDATE_NOTE_TEXT,
                    ));
                } else if conversation[index].text_content() == *header
                    && adoption == super::prompt_update::HeaderAdoption::Adopt
                {
                    super::prompt_update::stamp_section_fingerprints(
                        &mut conversation[index],
                        &assembled.section_fingerprints,
                    );
                    super::prompt_update::stamp_prompt_provenance(
                        &mut conversation[index],
                        &assembled.provenance,
                        None,
                    );
                }
            }
        }
    }
    conversation.retain(|m| !is_dynamic_context_message(m) && !is_incremental_note(m));
    let inline_start = stable_system_index(conversation)
        .map(|index| index + 1)
        .unwrap_or(0);
    let mut inline_notes: Vec<&IncrementalNote> = Vec::new();
    if let Some(ref note) = adoption_note {
        inline_notes.push(note);
    }
    inline_notes.extend(assembled.notes.iter().filter(|note| !note.tail));
    for (inline_index, note) in (inline_start..).zip(inline_notes.iter()) {
        conversation.insert(inline_index, incremental_note_message(note));
    }
    for note in assembled.notes.iter().filter(|note| note.tail) {
        conversation.push(incremental_note_message(note));
    }
    super::runtime_context::apply_runtime_context(conversation, &assembled.runtime_context);
}
