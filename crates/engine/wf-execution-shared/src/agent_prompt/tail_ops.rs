use std::collections::HashMap;

use serde_json::Value;

use super::AssembledPrompt;

/// Marker for volatile tail messages, sharing the `type` metadata convention
/// with `tool_visibility` tail announcements.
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
/// Metadata flag stamped only on dynamic-context messages produced by
/// prompt assembly, so loop entry can tell a freshly assembled tail
/// from a stale one carried in imported history.
pub const DYNAMIC_CONTEXT_SOURCE_KEY: &str = "source";
pub const DYNAMIC_CONTEXT_ASSEMBLED_SOURCE: &str = "prompt_assembly";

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

/// How the volatile tail travels: as a separate marked user message, so
/// dynamic state reads as the latest round user context while the user
/// task stays pure input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DynamicTailBearing {
    #[default]
    SeparateUserMessage,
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
    message.metadata = Some(std::collections::HashMap::from([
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

/// Drop every stale volatile tail message from imported history so cross-round
/// imports never accumulate old tails. Fresh tails are added after this
/// filter, so unconditional removal is correct at import time.
pub fn strip_dynamic_context_messages(
    conversation: Vec<wf_types::message::Message>,
) -> Vec<wf_types::message::Message> {
    conversation
        .into_iter()
        .filter(|m| !is_dynamic_context_message(m))
        .collect()
}

/// Split inbound history into filtered history plus a preserved trailing
/// fresh tail. Stale tails in the middle are dropped; a suffix of marked
/// messages is treated as the freshly assembled tail and kept. Used where the
/// fresh tail already sits at the end of the inbound conversation.
pub fn split_trailing_dynamic_tail(
    conversation: Vec<wf_types::message::Message>,
) -> (
    Vec<wf_types::message::Message>,
    Vec<wf_types::message::Message>,
) {
    let mut trailing = Vec::new();
    let mut rest = conversation;
    while rest.last().map(is_dynamic_context_message).unwrap_or(false) {
        let stale = rest.pop().expect("non-empty");
        if is_assembled_dynamic_context_message(&stale) {
            trailing.push(stale);
        }
    }
    trailing.reverse();
    let filtered: Vec<wf_types::message::Message> = rest
        .into_iter()
        .filter(|m| !is_dynamic_context_message(m))
        .collect();
    (filtered, trailing)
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
pub fn dynamic_context_message(content: String) -> wf_types::message::Message {
    let mut message = wf_types::message::Message::user_text(content);
    message.metadata = Some(HashMap::from([
        (
            "type".to_string(),
            Value::String(DYNAMIC_CONTEXT_MESSAGE_TYPE.to_string()),
        ),
        (
            DYNAMIC_CONTEXT_SOURCE_KEY.to_string(),
            Value::String(DYNAMIC_CONTEXT_ASSEMBLED_SOURCE.to_string()),
        ),
    ]));
    message
}

/// True for dynamic-context messages produced by prompt assembly in
/// this boundary pass, as opposed to stale marked messages carried
/// in imported history.
pub fn is_assembled_dynamic_context_message(msg: &wf_types::message::Message) -> bool {
    is_dynamic_context_message(msg)
        && msg
            .metadata
            .as_ref()
            .and_then(|meta| meta.get(DYNAMIC_CONTEXT_SOURCE_KEY))
            == Some(&Value::String(DYNAMIC_CONTEXT_ASSEMBLED_SOURCE.to_string()))
}

/// Apply assembled outputs to a round conversation with the default
/// adoption behavior: the candidate header replaces an existing
/// different one. This is the historical entry; boundary-aware
/// callers use [`apply_assembled_prompt_with_adoption`].
pub fn apply_assembled_prompt(
    conversation: &mut Vec<wf_types::message::Message>,
    assembled: &AssembledPrompt,
    bearing: DynamicTailBearing,
) {
    apply_assembled_prompt_with_adoption(
        conversation,
        assembled,
        bearing,
        super::prompt_update::HeaderAdoption::Adopt,
    );
}

/// Apply assembled outputs to a round conversation under an explicit
/// adoption decision: insert the stable header as the leading system
/// message once, carry incremental notes at their declared position,
/// then append the volatile tail. Stored notes and tails are dropped
/// first, so repeated assembly stays idempotent. The user task
/// message stays pure input and is never mutated here.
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
    bearing: DynamicTailBearing,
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
                conversation.insert(0, message);
            }
            Some(index) => {
                if conversation[index].text_content() != *header
                    && adoption == super::prompt_update::HeaderAdoption::Adopt
                {
                    conversation[index].content =
                        wf_types::message::MessageContentValue::Text(header.clone());
                    super::prompt_update::stamp_prompt_hash(&mut conversation[index]);
                    super::prompt_update::stamp_section_fingerprints(
                        &mut conversation[index],
                        &assembled.section_fingerprints,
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
    if let Some(ref tail) = assembled.volatile_tail {
        match bearing {
            DynamicTailBearing::SeparateUserMessage => {
                conversation.push(dynamic_context_message(tail.clone()));
            }
        }
    }
}
