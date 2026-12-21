//! Single owner for agent prompt assembly: stable header plus volatile tail.
//!
//! Both the workflow `AGENT_LOOP` handler and the direct composition boundary
//! call this module so one agent definition renders identically on both
//! entries. The module holds no executor and knows nothing about session
//! origins; it only turns a [`wf_types::agent::AgentConfig`] plus a narrow variable view
//! into texts and into the messages that carry them.
//!
//! Stable header: inline `system_prompt` wins, `system_prompt_template_id`
//! renders next, instruction-bearing dynamic sections (custom sections and
//! project instructions) prepend. Time, todo, pinned and workspace content
//! never enter here.
//!
//! Runtime context (environment, static skill and workflow lists, skill
//! metadata, MCP summary) is delivered as append-only tail user messages,
//! never as part of the stable header, so operational changes do not
//! rewrite the system prefix or require confirmation.
//!
//! Volatile tail: current time plus todo, pinned, workspace tree and custom
//! data are captured at the task boundary and rendered per request; the
//! tail is never inserted into stored conversation history.

pub mod exposure;
pub mod project_instructions;
pub mod prompt_update;
pub mod runtime_context;
pub mod stable_header;
pub mod tail_ops;
pub mod variables;
pub mod volatile_tail;

#[cfg(test)]
mod tests;

pub use exposure::{build_exposure_artifacts, ExposureArtifacts};
pub use prompt_update::{
    adopt_stable_header, adopt_stable_header_full, adopt_stable_header_with_sections,
    compress_history_before_adopt, detect_prompt_update, detect_prompt_update_detailed,
    detect_prompt_update_with_source, history_message_count, parse_prompt_update_decision,
    prompt_header_hash, prompt_update_prompt_text, register_prompt_update, remove_stable_header,
    resolve_concrete_profile_id, stable_header_provenance, stable_header_sections,
    stable_header_text, HeaderAdoption, PromptCandidateSource, PromptProvenance,
    PromptProvenanceFile, PromptUpdateHandler, PromptUpdateKind, PromptUpdateProposal,
    PromptUpdateRequest, PROMPT_PREVIOUS_HASH_METADATA_KEY, PROMPT_PROVENANCE_METADATA_KEY,
    PROMPT_SECTIONS_METADATA_KEY, PROMPT_UPDATE_NOTE_KEY, PROMPT_UPDATE_NOTE_TEXT,
    PROMPT_UPDATE_REMOVAL_NOTE_TEXT, STABLE_HEADER_MESSAGE_TYPE,
};
pub use runtime_context::{
    apply_runtime_context, is_runtime_context_message, last_runtime_context_sections,
    runtime_context_message, runtime_context_sections, RuntimeContext, RuntimeSection,
    RUNTIME_CONTEXT_MESSAGE_TYPE, RUNTIME_SECTIONS_METADATA_KEY,
};
pub use stable_header::{
    build_stable_header, build_stable_header_full, build_stable_header_with_source,
    resolve_system_prompt_text, resolve_system_prompt_with_source, StableHeaderAssembly,
};
pub use tail_ops::{
    apply_assembled_prompt, apply_assembled_prompt_with_adoption, dynamic_context_message,
    has_stable_system_message, incremental_note_message, is_dynamic_context_message,
    is_incremental_note, is_tool_change_message, is_tool_visibility_message, note_key,
    stable_system_message, strip_dynamic_context_messages, strip_incremental_notes,
    strip_tool_announcements, tool_change_message, IncrementalNote, AUTHORIZATION_NOTE_KEY,
    DYNAMIC_CONTEXT_MESSAGE_TYPE, INCREMENTAL_NOTE_MESSAGE_TYPE,
    PROJECT_INSTRUCTIONS_DRIFT_NOTE_KEY, TOOL_CHANGE_MESSAGE_TYPE, TOOL_CHANGE_NOTE_KEY,
    TOOL_VISIBILITY_MESSAGE_TYPE,
};
pub use variables::{PromptEnvironment, VariableSource};
pub use volatile_tail::{
    build_volatile_tail, build_volatile_tail_from_inputs, capture_dynamic_context_inputs,
};

/// Stable header, runtime declarations and volatile inputs for one run.
pub struct AssembledPrompt {
    pub stable_header: Option<String>,
    /// Why the stable header is present or absent, for boundary
    /// detection: a configured-but-missing template is a removal,
    /// a render failure or an unconfigured assembly is not.
    pub prompt_source: PromptCandidateSource,
    /// Per-section content fingerprints for the instruction sections that
    /// rendered into the stable header, keyed by section name.
    pub section_fingerprints: std::collections::HashMap<String, String>,
    /// Rendering provenance of the stable header (source kind,
    /// template identity, project files). Audit and presentation
    /// only; change detection never reads it.
    pub provenance: PromptProvenance,
    /// Runtime sections delivered as tail declarations.
    pub runtime_context: RuntimeContext,
    /// Captured volatile inputs for per-request tail rendering.
    pub volatile_context: Option<wf_types::dynamic_context::DynamicContextInputs>,
    /// Incremental explanations carried as marked user messages. Inline notes
    /// do not compete with the volatile tail for the model's attention.
    pub notes: Vec<IncrementalNote>,
}

/// Assemble outputs for one run. `working_directory` carries the
/// execution workdir into the runtime environment section so relative
/// tool paths resolve against a model-visible base; `None` keeps the
/// historical process-cwd fallback.
pub fn assemble_agent_prompt(
    agent_config: Option<&wf_types::agent::AgentConfig>,
    vars: &impl VariableSource,
    env: &PromptEnvironment,
    available: wf_tools::tool_exposure::AvailablePool<'_>,
    working_directory: Option<&str>,
    untracked_write_prefixes: &[String],
) -> AssembledPrompt {
    // Path authorization is rendered at the loop boundary from the durable
    // authorization state, not from this caller-supplied scope snapshot.
    let _ = untracked_write_prefixes;
    let assembly = build_stable_header_full(agent_config, env, available, working_directory);
    AssembledPrompt {
        stable_header: assembly.header,
        prompt_source: assembly.source,
        section_fingerprints: assembly.section_fingerprints,
        provenance: assembly.provenance,
        runtime_context: assembly.runtime_context,
        volatile_context: capture_dynamic_context_inputs(agent_config, vars),
        notes: Vec::new(),
    }
}

/// Render the model-facing note for a durable authorization state. Grants
/// marked `None` are deliberately invisible; `Category` announcements never
/// disclose their concrete paths.
pub fn authorization_note(
    state: &wf_types::tool::path_grant::AuthorizationState,
) -> Option<IncrementalNote> {
    let paths = state.disclosed_prefixes();
    let categories = state.disclosed_categories();
    if paths.is_empty() && categories.is_empty() {
        return None;
    }
    let mut lines = vec!["[Path authorization] Standing path access is active.".to_string()];
    if !paths.is_empty() {
        lines.push(format!(
            "Writable paths outside checkpoint tracking: {}.",
            paths.join(", ")
        ));
    }
    if !categories.is_empty() {
        lines.push(format!(
            "Applied authorization presets: {}.",
            categories.join(", ")
        ));
    }
    lines.push("Untracked writes cannot be restored.".to_string());
    Some(IncrementalNote::inline(
        AUTHORIZATION_NOTE_KEY,
        lines.join(" "),
    ))
}

/// Normalize a scope workdir for prompt display: absolute paths pass
/// through, relative paths anchor against the process cwd, and missing or
/// unresolvable values fall back to `None` (the renderer then reports the
/// process cwd itself).
pub fn normalize_prompt_workdir(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let candidate = std::path::Path::new(raw);
    if candidate.is_absolute() {
        return Some(raw.to_string());
    }
    std::env::current_dir()
        .ok()
        .map(|base| base.join(candidate).to_string_lossy().to_string())
}
