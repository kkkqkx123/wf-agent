use wf_execution_shared::agent_prompt::PromptEnvironment;
use wf_tools::callback::AgentLoopConfig;
use wf_types::agent::AgentConfig;
use wf_types::message::Message;

pub fn seed_initial_messages(conversation: &mut Vec<Message>, cfg: &AgentConfig) {
    let Some(initial) = cfg.initial_messages.as_ref() else {
        return;
    };
    if !conversation.is_empty() || initial.is_empty() {
        return;
    }
    conversation.extend(initial.iter().cloned());
}

/// Render tool exposure blocks from the resolved buckets. Runs for both
/// templated and untemplated configs so the direct path never falls back to
/// the builtin generation while the workflow path uses custom resources.
pub fn attach_exposure_artifacts(env: &PromptEnvironment, config: &mut AgentLoopConfig) {
    // `None` = unset: exposure blocks render against the definition-layer
    // fallback applied earlier, so the empty slice is the right view here.
    let artifacts = wf_execution_shared::agent_prompt::build_exposure_artifacts(
        env,
        config.tool_call_protocol.as_ref(),
        config.available_tool_names.as_deref(),
        &config.initial_tool_names,
        &config.discoverable_tool_names,
        &config.hidden_tool_names,
        config.enable_general_tool,
    );
    if let Some(description) = artifacts.general_description {
        config.general_description = Some(description);
    }
    if let Some(block) = artifacts.discoverable_metadata_block {
        config.discoverable_metadata_block = Some(block);
    }
}

/// Render the candidate assembly for a resolved template without
/// landing it. Boundary gates use this to compare the candidate
/// against the header a carried conversation was produced under
/// before deciding adoption.
pub fn assemble_candidate(
    env: &PromptEnvironment,
    agent_config: Option<&AgentConfig>,
    config: &AgentLoopConfig,
    input: &wf_tools::callback::AgentLoopInput,
) -> wf_execution_shared::agent_prompt::AssembledPrompt {
    use wf_execution_shared::agent_prompt::{assemble_agent_prompt, normalize_prompt_workdir};
    let workdir = config
        .file_scope
        .as_ref()
        .and_then(|scope| scope.workdir.as_deref());
    assemble_agent_prompt(
        agent_config,
        &input.context,
        env,
        wf_tools::tool_exposure::AvailablePool::from_option(config.available_tool_names.as_deref()),
        normalize_prompt_workdir(workdir).as_deref(),
        config
            .file_scope
            .as_ref()
            .and_then(|scope| scope.untracked_write_prefixes.as_deref())
            .unwrap_or_default(),
    )
}

/// Assemble the stable header and volatile tail for the resolved template and
/// land them in the round conversation. The header seeds the leading system
/// message once and the tail travels as a separate marked user message; stale
/// tails are dropped inside the apply step so no caller-side cleanup is
/// needed. The user task message stays pure input.
///
/// Adoption follows the environment policy: `Auto` replaces a
/// different carried header, while `Snapshot` and `Ask` keep the
/// active header. Ask decisions are resolved by async callers before
/// this synchronous assembly runs (they adopt the candidate through
/// the adoption helper when the user approves); unresolved asks
/// therefore defer to the snapshot for this task.
pub fn attach_prompt_assembly(
    env: &PromptEnvironment,
    agent_config: Option<&AgentConfig>,
    config: &mut AgentLoopConfig,
    input: &mut wf_tools::callback::AgentLoopInput,
) {
    use wf_execution_shared::agent_prompt::{
        apply_assembled_prompt_with_adoption, detect_prompt_update_detailed,
        stable_header_sections, stable_header_text, HeaderAdoption, PromptUpdateKind,
    };
    use wf_types::config::prompt_update::PromptUpdatePolicy;
    let assembled = assemble_candidate(env, agent_config, config, input);
    // Volatile context is captured here and rendered per request by the
    // loop; it is never written into the conversation.
    config.dynamic_context = assembled.volatile_context.clone();
    let adoption = match env.prompt_update_policy {
        PromptUpdatePolicy::Auto => {
            // A deleted template is an explicit removal, not a silent
            // keep: only the removal proposal changes the historical
            // replace-or-keep behavior of a missing candidate.
            let active = stable_header_text(&input.conversation);
            let active_sections = stable_header_sections(&input.conversation);
            match detect_prompt_update_detailed(
                active.as_deref(),
                &active_sections,
                assembled.stable_header.as_deref(),
                &assembled.section_fingerprints,
                assembled.prompt_source,
            ) {
                Some(proposal) if proposal.kind == PromptUpdateKind::Removal => {
                    HeaderAdoption::RemoveActive
                }
                _ => HeaderAdoption::Adopt,
            }
        }
        PromptUpdatePolicy::Snapshot | PromptUpdatePolicy::Ask => HeaderAdoption::KeepActive,
    };
    apply_assembled_prompt_with_adoption(&mut input.conversation, &assembled, adoption);
}
