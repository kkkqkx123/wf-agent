use std::collections::HashMap;

use serde_json::Value;
use wf_llm::LlmGateway;

use crate::interaction::{register_interaction, InteractionWait};

/// Stable key of the adoption boundary note. A fresh note with this key
/// replaces the previous one during assembly, and the note is cleared
/// together with the other incremental notes at the next assembly.
pub const PROMPT_UPDATE_NOTE_KEY: &str = "prompt_update";

/// Metadata type stamped on the stable header message so the header
/// can be located by marker rather than by position alone.
pub const STABLE_HEADER_MESSAGE_TYPE: &str = "stable_header";

/// Metadata key carrying the per-section fingerprint map on the
/// stable header message.
pub const PROMPT_SECTIONS_METADATA_KEY: &str = "prompt_sections";

/// Metadata key carrying the rendering provenance of the stable
/// header: which source produced the text and from what inputs.
pub const PROMPT_PROVENANCE_METADATA_KEY: &str = "prompt_provenance";

/// Metadata key carrying the hash of the header text this header
/// replaced, when the current header was adopted over an older one.
pub const PROMPT_PREVIOUS_HASH_METADATA_KEY: &str = "prompt_previous_hash";

/// One project instruction file that contributed to a rendered
/// header, with the hash of its full on-disk content. The hash covers
/// the untruncated file so audit can see changes beyond the render
/// budget; change detection itself compares rendered text only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptProvenanceFile {
    pub path: String,
    pub hash: String,
}

/// Rendering provenance of one stable header assembly: where the
/// base text came from and which inputs produced it. Recorded for
/// audit and diff presentation; never part of change detection,
/// which compares rendered text only.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PromptProvenance {
    /// `inline`, `template`, `builtin_fallback`, `dynamic_only`,
    /// `missing_template`, `render_failed`, `configured_empty`, or
    /// `not_configured`.
    pub source_kind: String,
    pub template_id: Option<String>,
    /// Hash of the registered template body, when one is registered.
    pub template_hash: Option<String>,
    /// Hash of the canonicalized template variables, when configured.
    pub variables_hash: Option<String>,
    pub project_files: Vec<PromptProvenanceFile>,
}

impl PromptProvenance {
    pub fn is_empty(&self) -> bool {
        self.source_kind.is_empty()
            && self.template_id.is_none()
            && self.template_hash.is_none()
            && self.variables_hash.is_none()
            && self.project_files.is_empty()
    }

    pub fn builtin_fallback(&self) -> bool {
        self.source_kind == "builtin_fallback"
    }

    pub fn to_metadata_value(&self) -> Value {
        serde_json::json!({
            "source_kind": self.source_kind,
            "template_id": self.template_id,
            "template_hash": self.template_hash,
            "variables_hash": self.variables_hash,
            "project_files": self.project_files.iter().map(|file| serde_json::json!({
                "path": file.path,
                "hash": file.hash,
            })).collect::<Vec<_>>(),
        })
    }
    /// Parse a provenance record written by [`Self::to_metadata_value`].
    pub fn from_metadata_value(value: &Value) -> Self {
        let Some(object) = value.as_object() else {
            return Self::default();
        };
        let files = object
            .get("project_files")
            .and_then(|value| value.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        Some(PromptProvenanceFile {
                            path: item.get("path")?.as_str()?.to_string(),
                            hash: item.get("hash")?.as_str()?.to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            source_kind: object
                .get("source_kind")
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .to_string(),
            template_id: object
                .get("template_id")
                .and_then(|value| value.as_str())
                .map(str::to_string),
            template_hash: object
                .get("template_hash")
                .and_then(|value| value.as_str())
                .map(str::to_string),
            variables_hash: object
                .get("variables_hash")
                .and_then(|value| value.as_str())
                .map(str::to_string),
            project_files: files,
        }
    }
}

/// Model-visible note recorded when a candidate header replaces the
/// active one at a task boundary.
pub const PROMPT_UPDATE_NOTE_TEXT: &str = "System prompt updated at this task boundary. Earlier messages were produced under the previous system prompt; follow the current system prompt where they conflict.";

/// Model-visible note recorded when the stable header is removed at a
/// task boundary because its template no longer exists.
pub const PROMPT_UPDATE_REMOVAL_NOTE_TEXT: &str = "System prompt removed at this task boundary: the configured prompt template no longer exists. Earlier messages were produced under the previous system prompt.";

/// How an assembled candidate header lands on a conversation that may
/// already carry a stable header from an earlier task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderAdoption {
    /// Replace (or insert) the candidate as the stable header.
    Adopt,
    /// Remove the existing stable header without inserting a
    /// replacement. Only produced for an explicit removal proposal
    /// (the configured template is gone); a missing candidate alone
    /// never removes silently.
    RemoveActive,
    /// Keep the existing stable header untouched. A conversation
    /// without one still receives the candidate: the first assembly of
    /// an instance defines its prompt.
    KeepActive,
}

/// User-facing decision parsed from a prompt update interaction
/// response. Anything other than an explicit apply answer defers to
/// the snapshot, so malformed or partial responses never adopt.
///
/// Accepted affirmative shapes: the bare label `"apply"`/`"adopt"`
/// posted by generic question surfaces, `{decision: "apply"}` posted
/// by the dedicated web surface, `{approved: true}` in approval
/// vocabulary, and the web question-channel shape
/// `{answers: [{selectedValue|customInput: "apply"}]}` (first answer
/// only) so a prompt update answered through that channel still
/// resolves instead of failing closed.
pub fn parse_prompt_update_decision(response: &Value) -> HeaderAdoption {
    if decision_affirmed(response) {
        HeaderAdoption::Adopt
    } else {
        HeaderAdoption::KeepActive
    }
}

fn decision_affirmed(response: &Value) -> bool {
    match response {
        Value::String(text) => is_apply_label(text),
        Value::Bool(value) => *value,
        Value::Object(map) => {
            map.get("decision")
                .and_then(|value| value.as_str())
                .is_some_and(is_apply_label)
                || map.get("apply").and_then(|value| value.as_bool()) == Some(true)
                || map.get("approved").and_then(|value| value.as_bool()) == Some(true)
                || map
                    .get("answers")
                    .and_then(|value| value.as_array())
                    .and_then(|answers| answers.first())
                    .is_some_and(answer_affirmed)
        }
        _ => false,
    }
}

fn is_apply_label(text: &str) -> bool {
    text == "apply" || text == "adopt"
}

fn answer_affirmed(answer: &Value) -> bool {
    let Some(map) = answer.as_object() else {
        return false;
    };
    [
        "selectedValue",
        "selected_value",
        "customInput",
        "custom_input",
    ]
    .iter()
    .any(|key| {
        map.get(*key)
            .and_then(|value| value.as_str())
            .is_some_and(is_apply_label)
    })
}

/// Register a pending prompt update decision and return its id plus
/// the wait channel. Callers publish the request (event and/or
/// persisted record) after registering, mirroring the user
/// interaction pattern, so a fast answer cannot race the wait.
pub fn register_prompt_update() -> (String, InteractionWait) {
    register_interaction()
}

/// Blake3 hex digest of a rendered header. Recorded as message
/// metadata so checkpoints and stored conversations carry the
/// provenance of the prompt that actually governed a run.
pub fn prompt_header_hash(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

/// Whether a proposal replaces the active header with a rendered
/// candidate or removes it because the configured template is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptUpdateKind {
    Replacement,
    Removal,
}

/// Why an assembled candidate is present or absent. Detection needs
/// the distinction: a deleted template is a removal the user must
/// confirm, while a render failure (template present, variables
/// missing) keeps the active header silently instead of asking the
/// user to ratify a transient error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PromptCandidateSource {
    /// A prompt text was rendered (inline, template, or dynamic
    /// sections alone).
    Present,
    /// A template id is configured and registered templates were
    /// searched, but no template with that id exists and no built-in
    /// fallback rendered.
    MissingTemplate,
    /// A template exists but rendering failed, or no registry was
    /// available to render through.
    RenderFailed,
    /// No prompt is configured at all (no inline text, no template
    /// id, no dynamic sections). The assembly has no opinion about
    /// the header, so an active header is never disturbed.
    #[default]
    NotConfigured,
    /// An agent configuration exists but resolves to no prompt text
    /// and no dynamic sections: the prompt was deliberately cleared.
    /// Unlike `NotConfigured` this is an opinionated empty assembly,
    /// so a carried header becomes a removal candidate.
    ConfiguredEmpty,
}

/// A detected difference between the header a carried conversation
/// was produced under and the freshly rendered candidate. Produced
/// only at task boundaries; carries everything a confirmation UI
/// needs without the full texts (those travel in the interaction
/// record for the separate diff entry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptUpdateProposal {
    pub kind: PromptUpdateKind,
    pub active_hash: String,
    pub candidate_hash: String,
    /// Character counts of both rendered headers. A removal proposal
    /// reports the candidate side as an empty text.
    pub active_chars: usize,
    pub candidate_chars: usize,
    /// Line-level churn between the two rendered headers.
    pub added_lines: usize,
    pub removed_lines: usize,
    /// Section keys whose fingerprints differ (empty for proposals
    /// detected without section information).
    pub changed_sections: Vec<String>,
    /// True when the two headers differ only cosmetically
    /// (whitespace and instruction-heading paths), so the boundary
    /// may sync the new bytes without asking and without compression.
    pub cosmetic_only: bool,
    /// Rendering provenance of the candidate (source kind, template
    /// identity, project files). Audit and presentation only.
    pub source_kind: String,
    pub template_id: Option<String>,
    pub builtin_fallback: bool,
    pub project_files: Vec<PromptProvenanceFile>,
}

impl PromptUpdateProposal {
    /// Attach the candidate's rendering provenance for audit,
    /// presentation, and the built-in-fallback wording.
    pub fn record_provenance(&mut self, provenance: &PromptProvenance) {
        self.source_kind = provenance.source_kind.clone();
        self.template_id = provenance.template_id.clone();
        self.builtin_fallback = provenance.builtin_fallback();
        self.project_files = provenance.project_files.clone();
    }
}

/// Compare the active header text (if any) with a rendered candidate.
/// Returns `None` when there is nothing to decide: no active header
/// (first assembly of an instance) or byte-identical renders.
pub fn detect_prompt_update(active: Option<&str>, candidate: &str) -> Option<PromptUpdateProposal> {
    detect_prompt_update_with_source(active, Some(candidate), PromptCandidateSource::Present)
}

/// Compare the active header with a candidate that may be absent,
/// using the candidate source to tell deletions from failures. A
/// removal proposal is generated only when a template that should
/// render is missing; render failures and unconfigured assemblies
/// yield no proposal so the active header stays untouched.
pub fn detect_prompt_update_with_source(
    active: Option<&str>,
    candidate: Option<&str>,
    source: PromptCandidateSource,
) -> Option<PromptUpdateProposal> {
    detect_prompt_update_detailed(active, &HashMap::new(), candidate, &HashMap::new(), source)
}

/// Section-aware detection: compares per-section fingerprints when
/// both sides carry them, classifies the change, and treats a
/// vanished instruction-bearing section set as a removal even when
/// the base-prompt source alone would stay silent (the sections
/// were the whole header). Render failures never propose, whatever
/// candidate text dynamic sections may have produced.
pub fn detect_prompt_update_detailed(
    active: Option<&str>,
    active_sections: &HashMap<String, String>,
    candidate: Option<&str>,
    candidate_sections: &HashMap<String, String>,
    source: PromptCandidateSource,
) -> Option<PromptUpdateProposal> {
    let active = active?;
    if source == PromptCandidateSource::RenderFailed {
        return None;
    }
    match candidate {
        Some(candidate) => {
            if active == candidate {
                return None;
            }
            Some(build_proposal_detailed(
                PromptUpdateKind::Replacement,
                active,
                candidate,
                active_sections,
                candidate_sections,
            ))
        }
        None => {
            if source == PromptCandidateSource::MissingTemplate
                || source == PromptCandidateSource::ConfiguredEmpty
            {
                return Some(build_proposal_detailed(
                    PromptUpdateKind::Removal,
                    active,
                    "",
                    active_sections,
                    candidate_sections,
                ));
            }
            if !active_sections.is_empty() && candidate_sections.is_empty() {
                return Some(build_proposal_detailed(
                    PromptUpdateKind::Removal,
                    active,
                    "",
                    active_sections,
                    candidate_sections,
                ));
            }
            None
        }
    }
}

fn classify_sections(
    active_sections: &HashMap<String, String>,
    candidate_sections: &HashMap<String, String>,
) -> Vec<String> {
    let mut keys: Vec<&String> = active_sections.keys().collect();
    keys.extend(candidate_sections.keys());
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter(|key| active_sections.get(*key) != candidate_sections.get(*key))
        .cloned()
        .collect()
}

/// Normalized form used only to classify a byte difference as
/// cosmetic: line trailing whitespace and a trailing final newline
/// are dropped, and project-instruction heading paths reduce to
/// their file name. A difference invisible under this normalization
/// carries no instruction change.
fn normalize_header_for_comparison(text: &str) -> String {
    let mut lines: Vec<String> = text
        .lines()
        .map(|line| {
            if let Some(path) = line.strip_prefix("# Project instructions: ") {
                let name = path.trim().rsplit('/').next().unwrap_or(path.trim());
                format!("# Project instructions: {name}")
            } else {
                line.trim_end().to_string()
            }
        })
        .collect();
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn is_cosmetic_difference(active: &str, candidate: &str) -> bool {
    !candidate.is_empty()
        && normalize_header_for_comparison(active) == normalize_header_for_comparison(candidate)
}

fn build_proposal_detailed(
    kind: PromptUpdateKind,
    active: &str,
    candidate: &str,
    active_sections: &HashMap<String, String>,
    candidate_sections: &HashMap<String, String>,
) -> PromptUpdateProposal {
    let mut proposal = build_proposal(kind, active, candidate);
    proposal.changed_sections = classify_sections(active_sections, candidate_sections);
    proposal.cosmetic_only =
        kind == PromptUpdateKind::Replacement && is_cosmetic_difference(active, candidate);
    proposal
}

fn build_proposal(kind: PromptUpdateKind, active: &str, candidate: &str) -> PromptUpdateProposal {
    let diff = similar::TextDiff::from_lines(active, candidate);
    let mut added_lines = 0usize;
    let mut removed_lines = 0usize;
    for change in diff.iter_all_changes() {
        match change.tag() {
            similar::ChangeTag::Insert => added_lines += 1,
            similar::ChangeTag::Delete => removed_lines += 1,
            similar::ChangeTag::Equal => {}
        }
    }
    PromptUpdateProposal {
        kind,
        active_hash: prompt_header_hash(active),
        candidate_hash: prompt_header_hash(candidate),
        active_chars: active.chars().count(),
        candidate_chars: candidate.chars().count(),
        added_lines,
        removed_lines,
        changed_sections: Vec::new(),
        cosmetic_only: false,
        source_kind: String::new(),
        template_id: None,
        builtin_fallback: false,
        project_files: Vec::new(),
    }
}

/// Human-readable confirmation prompt for one proposal. The same
/// text travels in the interaction record (generic question
/// surfaces render it verbatim) and in event metadata.
pub fn prompt_update_prompt_text(proposal: &PromptUpdateProposal) -> String {
    match proposal.kind {
        PromptUpdateKind::Replacement => {
            let fallback_note = if proposal.builtin_fallback {
                " The configured template is missing; the built-in default text was rendered instead."
            } else {
                ""
            };
            format!(
                "System prompt changed (+{} / -{} lines, {} -> {} chars). Apply the new system prompt for this task? Applying invalidates the cached prompt prefix.{}",
                proposal.added_lines,
                proposal.removed_lines,
                proposal.active_chars,
                proposal.candidate_chars,
                fallback_note,
            )
        }
        PromptUpdateKind::Removal => format!(
            "System prompt template removed (-{} lines, {} -> {} chars). Remove the system prompt for this task? Removing invalidates the cached prompt prefix.",
            proposal.removed_lines,
            proposal.active_chars,
            proposal.candidate_chars,
        ),
    }
}

/// Index of the stable header message, when one is present. Marked
/// announcements never count, matching the stable header location
/// rule used during assembly. The locator itself lives in
/// `tail_ops` so assembly and detection cannot drift apart.
fn stable_header_index(conversation: &[wf_types::message::Message]) -> Option<usize> {
    super::tail_ops::stable_system_index(conversation)
}

/// Per-section fingerprints recorded on the active stable header,
/// when the header carries them. Empty-handled by callers as
/// "unknown", which falls back to whole-text classification.
pub fn stable_header_sections(
    conversation: &[wf_types::message::Message],
) -> HashMap<String, String> {
    let Some(index) = stable_header_index(conversation) else {
        return HashMap::new();
    };
    let Some(object) = conversation[index]
        .metadata
        .as_ref()
        .and_then(|meta| meta.get(PROMPT_SECTIONS_METADATA_KEY))
        .and_then(|value| value.as_object())
    else {
        return HashMap::new();
    };
    object
        .iter()
        .filter_map(|(key, value)| value.as_str().map(|text| (key.clone(), text.to_string())))
        .collect()
}

/// Rendering provenance recorded on the active stable header, when
/// the header carries it. Empty provenance means unknown.
pub fn stable_header_provenance(conversation: &[wf_types::message::Message]) -> PromptProvenance {
    let Some(index) = stable_header_index(conversation) else {
        return PromptProvenance::default();
    };
    let Some(value) = conversation[index]
        .metadata
        .as_ref()
        .and_then(|meta| meta.get(PROMPT_PROVENANCE_METADATA_KEY))
    else {
        return PromptProvenance::default();
    };
    PromptProvenance::from_metadata_value(value)
}

/// Text of the stable system header in a conversation, if one is
/// present.
pub fn stable_header_text(conversation: &[wf_types::message::Message]) -> Option<String> {
    let index = stable_header_index(conversation)?;
    Some(conversation[index].text_content())
}

/// Write an approved candidate into a conversation that was assembled
/// under the snapshot decision: replaces the stable header in place
/// (or inserts it at the front) and records the adoption note next
/// to it. Returns `true` when the stored header actually changed.
pub fn adopt_stable_header(
    conversation: &mut Vec<wf_types::message::Message>,
    candidate: &str,
) -> bool {
    adopt_stable_header_with_sections(conversation, candidate, &HashMap::new())
}

/// As [`adopt_stable_header`], recording the candidate's per-section
/// fingerprints on the adopted header so the next boundary can
/// classify changes against them.
pub fn adopt_stable_header_with_sections(
    conversation: &mut Vec<wf_types::message::Message>,
    candidate: &str,
    candidate_sections: &HashMap<String, String>,
) -> bool {
    adopt_stable_header_impl(conversation, candidate, candidate_sections, None)
}

/// As [`adopt_stable_header_with_sections`], additionally recording
/// the candidate's rendering provenance and the hash of the header
/// text being replaced, so every adoption leaves an auditable chain.
pub fn adopt_stable_header_full(
    conversation: &mut Vec<wf_types::message::Message>,
    candidate: &str,
    candidate_sections: &HashMap<String, String>,
    provenance: &PromptProvenance,
) -> bool {
    adopt_stable_header_impl(
        conversation,
        candidate,
        candidate_sections,
        Some(provenance),
    )
}

fn adopt_stable_header_impl(
    conversation: &mut Vec<wf_types::message::Message>,
    candidate: &str,
    candidate_sections: &HashMap<String, String>,
    provenance: Option<&PromptProvenance>,
) -> bool {
    match stable_header_index(conversation) {
        None => {
            let mut message = super::tail_ops::stable_system_message(candidate.to_string());
            stamp_section_fingerprints(&mut message, candidate_sections);
            if let Some(provenance) = provenance {
                stamp_prompt_provenance(&mut message, provenance, None);
            }
            conversation.insert(0, message);
            true
        }
        Some(index) => {
            let previous_text = conversation[index].text_content();
            if previous_text == candidate {
                stamp_section_fingerprints(&mut conversation[index], candidate_sections);
                if let Some(provenance) = provenance {
                    stamp_prompt_provenance(&mut conversation[index], provenance, None);
                }
                return false;
            }
            let previous_hash = prompt_header_hash(&previous_text);
            conversation[index].content =
                wf_types::message::MessageContentValue::Text(candidate.to_string());
            stamp_prompt_hash(&mut conversation[index]);
            stamp_section_fingerprints(&mut conversation[index], candidate_sections);
            if let Some(provenance) = provenance {
                stamp_prompt_provenance(&mut conversation[index], provenance, Some(&previous_hash));
            }
            let note = super::tail_ops::IncrementalNote::inline(
                PROMPT_UPDATE_NOTE_KEY,
                PROMPT_UPDATE_NOTE_TEXT,
            );
            conversation.insert(index + 1, super::tail_ops::incremental_note_message(&note));
            true
        }
    }
}

/// Record rendering provenance and (on replacement) the replaced
/// header's hash on a stable header message. An empty provenance
/// clears stale records so detection never reads another render's
/// audit trail.
pub(crate) fn stamp_prompt_provenance(
    message: &mut wf_types::message::Message,
    provenance: &PromptProvenance,
    previous_hash: Option<&str>,
) {
    if provenance.is_empty() && previous_hash.is_none() {
        if let Some(metadata) = message.metadata.as_mut() {
            metadata.remove(PROMPT_PROVENANCE_METADATA_KEY);
            metadata.remove(PROMPT_PREVIOUS_HASH_METADATA_KEY);
        }
        return;
    }
    let metadata = message.metadata.get_or_insert_with(Default::default);
    if provenance.is_empty() {
        metadata.remove(PROMPT_PROVENANCE_METADATA_KEY);
    } else {
        metadata.insert(
            PROMPT_PROVENANCE_METADATA_KEY.to_string(),
            provenance.to_metadata_value(),
        );
    }
    match previous_hash {
        Some(hash) => {
            metadata.insert(
                PROMPT_PREVIOUS_HASH_METADATA_KEY.to_string(),
                Value::String(hash.to_string()),
            );
        }
        None => {
            metadata.remove(PROMPT_PREVIOUS_HASH_METADATA_KEY);
        }
    }
}

/// Remove the stable header from a conversation after an approved
/// removal proposal, recording the removal note where the header
/// stood. Returns `true` when a header was actually removed.
pub fn remove_stable_header(conversation: &mut Vec<wf_types::message::Message>) -> bool {
    let Some(index) = stable_header_index(conversation) else {
        return false;
    };
    conversation.remove(index);
    let note = super::tail_ops::IncrementalNote::inline(
        PROMPT_UPDATE_NOTE_KEY,
        PROMPT_UPDATE_REMOVAL_NOTE_TEXT,
    );
    conversation.insert(index, super::tail_ops::incremental_note_message(&note));
    true
}

/// True for messages that carry conversation history rather than
/// assembly machinery: every message except the stable header and
/// the marked announcements (incremental notes, volatile tails, tool
/// visibility/change notices).
fn is_history_message(message: &wf_types::message::Message) -> bool {
    !super::tail_ops::is_incremental_note(message)
        && !super::tail_ops::is_dynamic_context_message(message)
        && !super::tail_ops::is_tool_visibility_message(message)
        && !super::tail_ops::is_tool_change_message(message)
        && !super::runtime_context::is_runtime_context_message(message)
}

/// Number of history messages pre-adopt compression would consider.
/// The stable header itself never counts.
pub fn history_message_count(conversation: &[wf_types::message::Message]) -> usize {
    let header_index = stable_header_index(conversation);
    conversation
        .iter()
        .enumerate()
        .filter(|(index, message)| Some(*index) != header_index && is_history_message(message))
        .count()
}

/// Resolve the concrete profile id used for auxiliary calls such as
/// pre-adopt summarization. Mirrors the agent entity freeze rule: an
/// empty id or the `default` sentinel resolves to the deployment default
/// profile; a literal profile id must exist in the registry.
pub fn resolve_concrete_profile_id(gateway: &LlmGateway, requested: &str) -> Option<String> {
    let registry = gateway.profile_registry();
    let trimmed = requested.trim();
    if !trimmed.is_empty() && trimmed != "default" {
        return registry.get(trimmed).map(|profile| profile.id);
    }
    registry.get_default().map(|profile| profile.id)
}

/// Compress the history produced under the previous header before a
/// new header is adopted, so the adopted prompt does not sit on top
/// of a long history written under conflicting instructions.
///
/// Keeps the stable header (wherever it currently stands) and the
/// most recent `keep_tail` history messages verbatim, summarizes the
/// older history into one user-role summary message placed right
/// after the header, and preserves every message from the tail on —
/// marked announcements included, so a freshly assembled volatile
/// tail survives. Returns `true` when the conversation was actually
/// compressed.
///
/// Compression is a view over the append-only history: the full
/// transcript remains in checkpoint archives. A failed summary call
/// leaves the conversation untouched and returns `false` — adoption
/// is never blocked by compression.
pub async fn compress_history_before_adopt(
    gateway: &LlmGateway,
    profile_id: &str,
    conversation: &mut Vec<wf_types::message::Message>,
    keep_tail: usize,
) -> bool {
    let header_index = stable_header_index(conversation);
    let history_positions: Vec<usize> = conversation
        .iter()
        .enumerate()
        .filter(|(index, message)| Some(*index) != header_index && is_history_message(message))
        .map(|(index, _)| index)
        .collect();
    if history_positions.len() <= keep_tail {
        return false;
    }
    let split = history_positions.len() - keep_tail;
    let tail_start = if split < history_positions.len() {
        history_positions[split]
    } else {
        conversation.len()
    };
    let head: Vec<wf_types::message::Message> = history_positions[..split]
        .iter()
        .map(|&index| conversation[index].clone())
        .collect();
    if head.is_empty() {
        return false;
    }
    let Some(profile_id) = resolve_concrete_profile_id(gateway, profile_id) else {
        tracing::warn!(
            profile_id,
            "pre-adopt history compression has no concrete profile; keeping the full history"
        );
        return false;
    };
    let summary = match crate::summarize_once(gateway, &profile_id, &head, None).await {
        Ok(message) => message.text_content(),
        Err(error) => {
            tracing::warn!(
                profile_id,
                error = %error,
                "pre-adopt history compression failed; keeping the full history"
            );
            return false;
        }
    };
    let summary = summary.trim();
    if summary.is_empty() {
        tracing::warn!(
            profile_id,
            "pre-adopt history compression returned an empty summary; keeping the full history"
        );
        return false;
    }
    let summary_message = wf_types::message::Message::user_text(format!(
        "[Summary of earlier conversation]\n{summary}"
    ));
    let mut rebuilt: Vec<wf_types::message::Message> = match header_index {
        Some(index) => conversation[..=index].to_vec(),
        None => Vec::new(),
    };
    rebuilt.push(summary_message);
    rebuilt.extend(conversation[tail_start..].iter().cloned());
    *conversation = rebuilt;
    true
}

/// One blocking prompt-update confirmation handed to the host
/// handler. Both rendered headers travel with the proposal so the
/// host can persist them for the separate diff entry; `timeout_ms`
/// carries a node-level override that wins over the host default.
pub struct PromptUpdateRequest {
    pub execution_id: String,
    /// Deferral-memory identity chosen by the caller: a
    /// conversation-derived key on the direct path, the execution id
    /// inside a workflow (where the per-execution freeze already
    /// asks at most once).
    pub session_key: String,
    pub proposal: PromptUpdateProposal,
    pub active_text: String,
    /// Empty for a removal proposal.
    pub candidate_text: String,
    pub timeout_ms: Option<u64>,
}

/// Host-supplied prompt update confirmation. Implementations present
/// the proposal to the user and block until answered or timed out;
/// returning `KeepActive` defers to the snapshot. Without an
/// implementation the engine falls back to the interaction registry
/// wait, and without any interaction channel it keeps the active
/// header.
#[async_trait::async_trait]
pub trait PromptUpdateHandler: Send + Sync {
    async fn decide(&self, request: &PromptUpdateRequest) -> HeaderAdoption;
}

/// Stamp the prompt hash metadata onto a stable header message.
pub(crate) fn stamp_prompt_hash(message: &mut wf_types::message::Message) {
    let hash = prompt_header_hash(&message.text_content());
    let metadata = message.metadata.get_or_insert_with(Default::default);
    metadata.insert("prompt_hash".to_string(), Value::String(hash));
    metadata.insert(
        "type".to_string(),
        Value::String(STABLE_HEADER_MESSAGE_TYPE.to_string()),
    );
}

/// Record per-section fingerprints on a stable header message. An
/// empty map removes any stale record so detection falls back to
/// whole-text classification instead of stale attribution.
pub(crate) fn stamp_section_fingerprints(
    message: &mut wf_types::message::Message,
    fingerprints: &HashMap<String, String>,
) {
    let metadata = message.metadata.get_or_insert_with(Default::default);
    if fingerprints.is_empty() {
        metadata.remove(PROMPT_SECTIONS_METADATA_KEY);
        return;
    }
    let object = fingerprints
        .iter()
        .map(|(key, value)| (key.clone(), Value::String(value.clone())))
        .collect();
    metadata.insert(
        PROMPT_SECTIONS_METADATA_KEY.to_string(),
        Value::Object(object),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parser_accepts_all_affirmative_shapes() {
        for response in [
            json!("apply"),
            json!("adopt"),
            json!({"decision": "apply"}),
            json!({"decision": "adopt"}),
            json!({"apply": true}),
            json!({"approved": true}),
            json!(true),
            json!({"answers": [{"selectedValue": "apply", "customInput": null}]}),
            json!({"answers": [{"selectedValue": null, "customInput": "apply"}]}),
            json!({"answers": [{"selected_value": "apply"}]}),
        ] {
            assert_eq!(
                parse_prompt_update_decision(&response),
                HeaderAdoption::Adopt,
                "{response} must adopt"
            );
        }
    }

    #[test]
    fn parser_defers_on_everything_else() {
        for response in [
            json!("defer"),
            json!(""),
            json!({"decision": "defer"}),
            json!({"approved": false}),
            json!(false),
            json!({"answers": [{"selectedValue": "defer", "customInput": null}]}),
            json!({"answers": []}),
            json!({"answers": [{"selectedValue": "defer"}, {"selectedValue": "apply"}]}),
            json!(null),
            json!([1, 2]),
            json!({"unrelated": "apply"}),
        ] {
            assert_eq!(
                parse_prompt_update_decision(&response),
                HeaderAdoption::KeepActive,
                "{response} must defer"
            );
        }
    }

    #[test]
    fn detection_distinguishes_removal_from_render_failure() {
        let active = "old line\nkeep";
        let removal = detect_prompt_update_with_source(
            Some(active),
            None,
            PromptCandidateSource::MissingTemplate,
        )
        .expect("missing template proposes removal");
        assert_eq!(removal.kind, PromptUpdateKind::Removal);
        assert_eq!(removal.candidate_chars, 0);
        assert_eq!(removal.candidate_hash, prompt_header_hash(""));
        assert_eq!(removal.added_lines, 0);
        assert_eq!(removal.removed_lines, 2);
        assert!(prompt_update_prompt_text(&removal).contains("template removed"));

        for source in [
            PromptCandidateSource::RenderFailed,
            PromptCandidateSource::NotConfigured,
            PromptCandidateSource::Present,
        ] {
            assert!(
                detect_prompt_update_with_source(Some(active), None, source).is_none(),
                "{source:?} without a candidate must not propose"
            );
        }
        assert!(
            detect_prompt_update_with_source(None, None, PromptCandidateSource::MissingTemplate)
                .is_none(),
            "no active header means nothing to remove"
        );
    }

    fn history_conversation() -> Vec<wf_types::message::Message> {
        use wf_types::message::MessageRole;
        let mut conversation = vec![super::super::tail_ops::stable_system_message(
            "old header".to_string(),
        )];
        for index in 0..5 {
            conversation.push(wf_types::message::Message {
                id: wf_types::Id::new(),
                role: if index % 2 == 0 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                content: wf_types::message::MessageContentValue::Text(format!("msg-{index}")),
                timestamp: wf_common::now(),
                tool_call_id: None,
                tool_name: None,
                tool_calls: None,
                thinking: None,
                thinking_signature: None,
                metadata: None,
            });
        }
        conversation
    }

    fn mock_gateway(scripted_text: &str) -> LlmGateway {
        let gateway = LlmGateway::new();
        let mock = std::sync::Arc::new(wf_llm::MockLlmClient::new());
        mock.script(wf_llm::LlmResponseSpec::text(scripted_text));
        gateway.register_mock("mock-sum", mock);
        let profile = wf_types::llm::LlmProfile {
            id: "mock-sum".to_string(),
            name: "mock-sum".to_string(),
            format: wf_types::llm::LlmFormat::OpenaiChat,
            provider_id: None,
            model: "mock-model".to_string(),
            supported_thinking_levels: Vec::new(),
            api_key: Some("sk-test".into()),
            base_url: None,
            request_limits: None,
            generation: None,
            timeout: None,
            max_retries: None,
            retry_delay: None,
            headers: None,
            metadata: None,
            tool_call_protocol: None,
            custom_body: None,
            custom_body_enabled: None,
            query_params: None,
            stream_options: None,
            context_window_size: None,
            max_output_tokens: None,
            proxy: None,
            no_proxy: None,
            circuit_breaker: None,
            prompt_caching: None,
            token_estimation: None,
            auth: None,
            compat: None,
            identity: None,
            transport: None,
            ws: None,
            env: None,
        };
        gateway
            .register_profile(profile)
            .expect("profile registers");
        gateway
    }

    #[tokio::test]
    async fn compression_summarizes_head_and_keeps_header_and_tail() {
        let gateway = mock_gateway("condensed history");
        let mut conversation = history_conversation();
        let compressed =
            compress_history_before_adopt(&gateway, "mock-sum", &mut conversation, 2).await;
        assert!(compressed);
        assert_eq!(conversation.len(), 4);
        assert_eq!(conversation[0].text_content(), "old header");
        assert!(conversation[1].text_content().contains("condensed history"));
        assert_eq!(conversation[1].role, wf_types::message::MessageRole::User);
        assert_eq!(conversation[2].text_content(), "msg-3");
        assert_eq!(conversation[3].text_content(), "msg-4");
    }

    #[tokio::test]
    async fn compression_failure_keeps_conversation_untouched() {
        let gateway = LlmGateway::new();
        let mut conversation = history_conversation();
        let before = conversation.clone();
        let compressed =
            compress_history_before_adopt(&gateway, "no-such-profile", &mut conversation, 2).await;
        assert!(!compressed);
        assert_eq!(conversation.len(), before.len());
        assert_eq!(conversation[5].text_content(), "msg-4");
    }

    #[tokio::test]
    async fn compression_skips_short_history() {
        let gateway = mock_gateway("unused");
        let mut conversation = history_conversation();
        let compressed =
            compress_history_before_adopt(&gateway, "mock-sum", &mut conversation, 5).await;
        assert!(!compressed);
        assert_eq!(conversation.len(), 6);
    }

    #[test]
    fn detailed_detection_lists_changed_sections_without_operational_class() {
        let active_sections: HashMap<String, String> = HashMap::from([
            ("base".to_string(), "hb".to_string()),
            ("environment".to_string(), "he1".to_string()),
        ]);
        let candidate_sections: HashMap<String, String> = HashMap::from([
            ("base".to_string(), "hb".to_string()),
            ("environment".to_string(), "he2".to_string()),
        ]);
        let proposal = detect_prompt_update_detailed(
            Some("old header"),
            &active_sections,
            Some("new header"),
            &candidate_sections,
            PromptCandidateSource::Present,
        )
        .expect("env-only change proposes");
        assert_eq!(proposal.changed_sections, vec!["environment".to_string()]);
        assert!(!proposal.cosmetic_only, "real text change is not cosmetic");
    }

    #[test]
    fn detailed_detection_proposes_removal_when_sections_vanish() {
        let active_sections: HashMap<String, String> =
            HashMap::from([("project_instructions".to_string(), "hp".to_string())]);
        let proposal = detect_prompt_update_detailed(
            Some("instructions only"),
            &active_sections,
            None,
            &HashMap::new(),
            PromptCandidateSource::NotConfigured,
        )
        .expect("sole-section deletion proposes removal");
        assert_eq!(proposal.kind, PromptUpdateKind::Removal);
        assert_eq!(
            proposal.changed_sections,
            vec!["project_instructions".to_string()]
        );
        assert!(!proposal.cosmetic_only);
    }

    #[test]
    fn detailed_detection_classifies_cosmetic_only_changes() {
        let whitespace = detect_prompt_update_with_source(
            Some("line one  \nline two\n"),
            Some("line one\nline two"),
            PromptCandidateSource::Present,
        )
        .expect("whitespace-only change proposes");
        assert!(whitespace.cosmetic_only);

        let heading = detect_prompt_update_with_source(
            Some("# Project instructions: /old/path/AGENTS.md\nrules"),
            Some("# Project instructions: /new/path/AGENTS.md\nrules"),
            PromptCandidateSource::Present,
        )
        .expect("heading-path change proposes");
        assert!(heading.cosmetic_only);

        let real = detect_prompt_update_with_source(
            Some("# Project instructions: /old/path/AGENTS.md\nrules v1"),
            Some("# Project instructions: /new/path/AGENTS.md\nrules v2"),
            PromptCandidateSource::Present,
        )
        .expect("real change proposes");
        assert!(!real.cosmetic_only);
    }

    #[test]
    fn detailed_detection_never_proposes_on_render_failure() {
        let proposal = detect_prompt_update_detailed(
            Some("old header"),
            &HashMap::new(),
            Some("partial dynamic header"),
            &HashMap::new(),
            PromptCandidateSource::RenderFailed,
        );
        assert!(proposal.is_none());
    }

    #[test]
    fn replacement_detection_is_unchanged() {
        let proposal = detect_prompt_update_with_source(
            Some("old line\nkeep"),
            Some("new line\nkeep"),
            PromptCandidateSource::Present,
        )
        .expect("changed render proposes");
        assert_eq!(proposal.kind, PromptUpdateKind::Replacement);
        assert_eq!(proposal.added_lines, 1);
        assert_eq!(proposal.removed_lines, 1);
        assert!(detect_prompt_update_with_source(
            Some("same"),
            Some("same"),
            PromptCandidateSource::MissingTemplate,
        )
        .is_none());
    }
}
