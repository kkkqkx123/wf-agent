use wf_tools::general::GENERAL_TOOL_NAME;
use wf_tools::registry::ToolRegistry;
use wf_tools::tool_exposure::ExposureInput;
use wf_types::llm::LlmRequest;
use wf_types::message::MessageRole;

use crate::entity::AgentLoopEntity;
use crate::error::AgentResult;
use crate::tool_router::ToolRouter;

/// Drift text when the project-instruction files on disk no longer
/// match the fingerprint frozen into the active header at loop
/// entry. Returns `None` when the header carries no
/// project-instructions section, when no workdir is known, or when
/// the files are unchanged.
fn project_instructions_drift_text(
    entity: &AgentLoopEntity,
    messages: &[wf_types::message::Message],
) -> Option<String> {
    let sections = wf_execution_shared::agent_prompt::stable_header_sections(messages);
    let frozen = sections.get("project_instructions")?;
    let workdir = entity
        .effective_config()
        .and_then(|config| config.file_scope.as_ref())
        .and_then(|scope| scope.workdir.as_deref())?;
    let workdir_path = std::path::Path::new(workdir);
    // Signature short-circuit: unchanged chain files (path, length,
    // modification time) reuse the last computed merged hash without
    // re-reading contents on every request.
    let signatures =
        wf_execution_shared::agent_prompt::project_instructions::project_instruction_signatures(
            workdir_path,
        );
    if let Some((cached_signatures, cached_hash)) = entity.project_drift_snapshot() {
        if cached_signatures == signatures {
            return (cached_hash.as_deref() != Some(frozen.as_str())).then(|| drift_note_text());
        }
    }
    let current =
        wf_execution_shared::agent_prompt::project_instructions::load_project_instructions(
            workdir_path,
        );
    let current_hash = current
        .as_deref()
        .map(wf_execution_shared::agent_prompt::prompt_header_hash);
    entity.store_project_drift(signatures, current_hash.clone());
    (current_hash.as_deref() != Some(frozen.as_str())).then(drift_note_text)
}

fn drift_note_text() -> String {
    "Project instruction files (AGENTS.md) changed on disk during this run. The system prompt above still governs; the updated instructions take effect at the next task boundary."
        .to_string()
}

/// Filter a frozen exposure through an active skill tool cap: only the
/// declared tools and the always-exempt `skill` tool survive, matching the
/// live resolution path. The `general` proxy follows the same rule as live
/// resolution and disappears when no capped-in discoverable tool remains.
fn retain_under_skill_cap(
    resolution: &mut wf_tools::tool_exposure::ExposureResolution,
    cap: &std::collections::HashSet<String>,
) {
    let keep = |tool: &wf_types::tool::Tool| {
        tool.name == wf_tools::SKILL_TOOL_NAME || cap.contains(&tool.name)
    };
    resolution.visible.retain(keep);
    resolution.discoverable.retain(keep);
    resolution.gated.retain(keep);
    resolution.hidden.retain(keep);
    if resolution.discoverable.is_empty() {
        resolution.general_enabled = false;
        resolution
            .visible
            .retain(|tool| tool.name != wf_tools::GENERAL_TOOL_NAME);
    }
}

/// Append the volatile dynamic-context tail rendered for this request.
/// The message lives only on the request clone; stored history keeps no
/// volatile tail.
fn append_volatile_tail(entity: &AgentLoopEntity, messages: &mut Vec<wf_types::message::Message>) {
    let Some(inputs) = entity
        .effective_config()
        .and_then(|config| config.dynamic_context.as_ref())
    else {
        return;
    };
    if let Some(text) = wf_execution_shared::agent_prompt::build_volatile_tail_from_inputs(inputs) {
        messages.push(wf_execution_shared::agent_prompt::dynamic_context_message(
            text,
        ));
    }
}

/// Build the LLM request for one agent iteration.
///
/// Single request construction point shared by blocking and streaming
/// iteration modes. The visible tool set resolves per turn from the
/// whitelist, exposure layers and formal activation, then renders from the
/// loop-entry frozen snapshot so background registry drift never reshapes
/// the schema mid-run; runtime blocks never mutate the schema either
/// (KV-cache friendly). Sampling
/// parameters are deliberately not hardcoded here: they come from the
/// referenced profile's `parameters`/`generation` and the per-run
/// generation override frozen on the entity, merged by the gateway.
///
/// `general_description` carries the assembly-time rendered description for
/// the `general` tool (from the `tool-visibility.general_description`
/// resource template); it is written into the routed tool copy so the
/// schema follows custom resource overrides while staying byte-stable
/// across turns. `None` keeps the builtin static description.
///
/// `discoverable_metadata_block` carries the assembly-time pre-rendered
/// discoverable-tool metadata (from the `tool-visibility.discoverable_metadata`
/// resource template). It is injected into the first system message at
/// request assembly time (placeholder replacement or tail append), exactly
/// when the `general` tool is exposed; `None` falls back to the built-in
/// metadata generation. The replacement is deterministic per turn, so the
/// system prompt stays byte-stable across turns (KV-cache friendly).
pub async fn build_agent_request(
    entity: &AgentLoopEntity,
    tool_registry: &ToolRegistry,
    stream: bool,
    general_description: Option<&str>,
    discoverable_metadata_block: Option<&str>,
) -> AgentResult<LlmRequest> {
    // The LLM sees the projected view (summary + tail when compressed),
    // never the full append-only history: compression shrinks requests
    // while checkpoints keep everything. Legacy volatile tails carried
    // in history are dropped; the fresh tail is rendered per request.
    let mut messages = wf_execution_shared::agent_prompt::strip_dynamic_context_messages(
        entity.conversation().read().await.view_messages(),
    );
    let (activated_tools, authorization) = {
        let state = entity.state.read().await;
        (
            state.tool_discovery().activated_tools.clone(),
            state.authorization().clone(),
        )
    };
    // The note is rebuilt from durable state on every request; stale copies
    // are removed from the per-request clone so compacted history cannot
    // resurrect an authorization that was later revoked.
    messages = wf_execution_shared::agent_prompt::strip_incremental_notes(
        messages,
        Some(wf_execution_shared::agent_prompt::AUTHORIZATION_NOTE_KEY),
    );
    if let Some(note) = wf_execution_shared::agent_prompt::authorization_note(&authorization) {
        messages.push(wf_execution_shared::agent_prompt::incremental_note_message(
            &note,
        ));
    }
    // Project-instruction drift inside a long-running loop: the
    // governing header stays frozen, but a changed instruction file
    // is announced on the per-request clone so the model does not
    // treat the frozen copy as current on disk. Adoption still
    // waits for the next task boundary.
    messages = wf_execution_shared::agent_prompt::strip_incremental_notes(
        messages,
        Some(wf_execution_shared::agent_prompt::PROJECT_INSTRUCTIONS_DRIFT_NOTE_KEY),
    );
    if let Some(text) = project_instructions_drift_text(entity, &messages) {
        messages.push(wf_execution_shared::agent_prompt::incremental_note_message(
            &wf_execution_shared::agent_prompt::IncrementalNote::inline(
                wf_execution_shared::agent_prompt::PROJECT_INSTRUCTIONS_DRIFT_NOTE_KEY,
                text,
            ),
        ));
    }

    // Explicit pure chat run: available pool set to an empty list with no
    // initial or discoverable tools. Renders no tools instead of resolving
    // an empty pool to all registered tools.
    if entity.is_explicit_no_tools() {
        append_volatile_tail(entity, &mut messages);
        return Ok(LlmRequest {
            tool_call_protocol: entity
                .tool_call_protocol()
                .map(|config| config.format.clone()),
            locked_tool_call_protocol: entity.tool_call_protocol().cloned(),
            execution_id: Some(entity.id().to_string()),
            stream: Some(stream),
            token_estimation: entity.token_estimation().cloned(),
            generation: entity.generation().cloned(),
            ..wf_types::llm::new_llm_request(entity.model().to_string(), messages)
        });
    }

    let skill_cap = wf_tools::skill_tool_cap(&entity.id().to_string());
    let exposure = wf_tools::resolve_tool_exposure(ExposureInput {
        registry: tool_registry,
        available: entity.available_pool(),
        initial_names: entity.initial_tool_names(),
        discoverable_names: entity.discoverable_tool_names(),
        hidden_names: entity.hidden_tool_names(),
        enable_general_tool: entity.enable_general_tool(),
        activated_tools: &activated_tools,
        exposure_overrides: &entity.exposure_overrides().iter().cloned().collect(),
        tool_cap: skill_cap.as_ref(),
    });
    // Frozen declarations: when the live registry drifted since loop entry,
    // keep rendering the stored entry declarations so the declaration array
    // stays byte-stable mid-run, including same-name schema changes. Drift
    // is announced explicitly on the per-request clone instead of silently
    // reshaping the schema; adoption waits for the next loop boundary.
    // Additions stay pending, removals and definition changes render from
    // the snapshot plus a notice, never as silent shrinkage.
    let mut frozen_exposure: Option<wf_tools::tool_exposure::ExposureResolution> = None;
    if let Some(snapshot) = entity.tool_snapshot() {
        let diff = crate::tool_snapshot::diff_snapshot(&snapshot, &exposure);
        if !diff.is_empty() {
            let mut frozen = wf_tools::tool_exposure::ExposureResolution {
                visible: snapshot.visible.clone(),
                discoverable: snapshot.discoverable.clone(),
                gated: snapshot.gated.clone(),
                hidden: snapshot.hidden.clone(),
                general_enabled: snapshot.general_enabled,
            };
            // A skill loaded mid-run narrows the tool set immediately; the
            // loop-entry snapshot predates that load, so replaying it
            // unfiltered would widen the schema back past the cap.
            if let Some(cap) = skill_cap.as_ref() {
                retain_under_skill_cap(&mut frozen, cap);
            }
            frozen_exposure = Some(frozen);
            if let Some(text) = crate::tool_snapshot::render_tool_change_text(&diff, &[], &[]) {
                messages.push(wf_execution_shared::agent_prompt::tool_change_message(
                    format!("{text}\nDrift is pending adoption at the next loop boundary."),
                ));
            }
        }
    }
    let effective_exposure = frozen_exposure.as_ref().unwrap_or(&exposure);
    // Opt-in turn-level projection (off by default): rewrite the projected
    // history to this turn's exposure when bucket changes (TOOL_VISIBILITY /
    // overrides) left stale call shapes behind. Rewriting churns the
    // system+history prefix that KV-cache friendliness relies on, so the
    // default keeps history verbatim and only the one-time loop-boundary
    // normalization runs. Stored history is never mutated here: `messages`
    // is a per-request clone of the projected view. Shape normalization
    // always precedes wire-format conversion (Native <-> text): the gateway
    // renders text-mode bodies from these native messages downstream, so id
    // pairing is remapped here first and never reinterpreted later.
    // Frozen runs project against the frozen exposure so history and schema
    // stay consistent without churning on background drift.
    if entity.history_normalization_enabled() {
        messages = wf_tools::general_history::normalize_history_for_exposure(
            &messages,
            effective_exposure,
        );
    }
    let mut router: ToolRouter = effective_exposure.clone().into();

    // The routed tool list is a clone, so the general description override
    // never touches the shared registry.
    if let Some(description) = general_description {
        if let Some(general) = router
            .visible
            .iter_mut()
            .find(|t| t.name == GENERAL_TOOL_NAME)
        {
            general.description = description.to_string();
        }
    }

    // Discoverable tool metadata injection: applied to the first system
    // message at request assembly time when the `general` tool is actually
    // exposed. The block is deterministic per turn (same exposure inputs,
    // same generation options), so the system prompt prefix stays
    // byte-stable across turns. Frozen runs inject from the frozen exposure
    // so metadata and schema stay in lockstep on drift.
    if effective_exposure.general_enabled && !effective_exposure.discoverable.is_empty() {
        let block = match discoverable_metadata_block {
            Some(block) => block.to_string(),
            None => {
                let options = wf_tools::discoverable_metadata_options(entity.tool_call_protocol());
                wf_tools::generate_discoverable_tools_metadata_with_options(
                    &effective_exposure.discoverable,
                    &options,
                )
            }
        };
        if let Some(system) = messages.iter_mut().find(|m| m.role == MessageRole::System) {
            if let wf_types::message::MessageContentValue::Text(text) = &mut system.content {
                *text = wf_tools::inject_tool_metadata_block(text, &block);
            }
        }
    }

    let tools = if router.visible.is_empty() {
        None
    } else {
        Some(
            router
                .visible
                .into_iter()
                .map(|tool| tool.wire_declaration())
                .collect(),
        )
    };

    append_volatile_tail(entity, &mut messages);
    Ok(LlmRequest {
        tools,
        tool_call_protocol: entity
            .tool_call_protocol()
            .map(|config| config.format.clone()),
        locked_tool_call_protocol: entity.tool_call_protocol().cloned(),
        execution_id: Some(entity.id().to_string()),
        stream: Some(stream),
        token_estimation: entity.token_estimation().cloned(),
        // The per-run generation override frozen at loop entry rides every
        // iteration request; the gateway merges it over the profile values.
        generation: entity.generation().cloned(),
        ..wf_types::llm::new_llm_request(entity.model().to_string(), messages)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::message::{Message, MessageContentValue, MessageRole};

    fn make_tool(id: &str, name: &str) -> wf_types::tool::Tool {
        wf_types::tool::Tool {
            id: id.into(),
            name: name.into(),
            description: format!("tool {name}"),
            tool_type: wf_types::tool::ToolType::Stateless,
            parameters: None,
            metadata: None,
            config: None,
            enabled: Some(true),
            strict: None,
            default_timeout_ms: None,
        }
    }

    fn make_registry() -> ToolRegistry {
        let registry = ToolRegistry::new();
        registry.register_tool(wf_tools::predefined::general::GENERAL.tool_def());
        registry.register_tool(make_tool("web_search", "web_search"));
        registry
    }

    async fn make_entity(system_prompt: &str) -> AgentLoopEntity {
        let entity = AgentLoopEntity::new(wf_types::Id::from("request-test".to_string()))
            .with_model("mock".to_string())
            .with_available_tool_names(vec!["general".to_string(), "web_search".to_string()])
            .with_initial_tool_names(vec!["web_search".to_string()])
            .with_discoverable_tool_names(vec!["web_search".to_string()]);
        entity.conversation().write().await.add_message(Message {
            id: wf_types::Id::new(),
            role: MessageRole::System,
            content: MessageContentValue::Text(system_prompt.to_string()),
            timestamp: wf_common::now(),
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        });
        entity
    }

    fn system_text(request: &LlmRequest) -> String {
        request
            .messages
            .iter()
            .find(|m| m.role == MessageRole::System)
            .and_then(|m| match &m.content {
                MessageContentValue::Text(t) => Some(t.clone()),
                MessageContentValue::Rich(_) => None,
            })
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn discoverable_metadata_replaces_placeholder_in_system_message() {
        let entity = make_entity("You are a coder.\n{DISCOVERABLE_TOOLS_METADATA}").await;
        let request = build_agent_request(&entity, &make_registry(), false, None, None)
            .await
            .expect("request must build");
        let text = system_text(&request);
        assert!(text.contains("web_search"), "metadata injected: {text}");
        assert!(
            !text.contains(wf_tools::DISCOVERABLE_TOOLS_METADATA_PLACEHOLDER),
            "placeholder replaced: {text}"
        );
    }

    #[tokio::test]
    async fn request_assembly_leaves_skill_anchor_to_prompt_assembly() {
        // Stage contract: the skill anchor is removed at prompt-assembly time
        // (skill metadata rides the runtime declaration), the discoverable
        // anchor resolves per request here. Request assembly must resolve its
        // own anchor while leaving the skill anchor untouched for the stage
        // that owns it.
        let entity =
            make_entity("You are a coder.\n{SKILLS_METADATA}\n{DISCOVERABLE_TOOLS_METADATA}").await;
        let request = build_agent_request(&entity, &make_registry(), false, None, None)
            .await
            .expect("request must build");
        let text = system_text(&request);
        assert!(
            !text.contains(wf_tools::DISCOVERABLE_TOOLS_METADATA_PLACEHOLDER),
            "own anchor resolved: {text}"
        );
        assert!(
            text.contains("{SKILLS_METADATA}"),
            "foreign anchor left for prompt assembly: {text}"
        );
    }

    #[tokio::test]
    async fn discoverable_metadata_appends_when_placeholder_absent() {
        let entity = make_entity("You are a coder.").await;
        let request = build_agent_request(&entity, &make_registry(), false, None, None)
            .await
            .expect("request must build");
        let text = system_text(&request);
        assert!(
            text.starts_with("You are a coder."),
            "original prompt preserved: {text}"
        );
        assert!(
            text.contains("web_search"),
            "metadata appended at the tail: {text}"
        );
    }

    #[tokio::test]
    async fn discoverable_metadata_injection_is_byte_stable_across_turns() {
        let entity = make_entity("You are a coder.\n{DISCOVERABLE_TOOLS_METADATA}").await;
        let first = build_agent_request(&entity, &make_registry(), false, None, None)
            .await
            .expect("first request");
        let second = build_agent_request(&entity, &make_registry(), false, None, None)
            .await
            .expect("second request");
        assert_eq!(
            system_text(&first),
            system_text(&second),
            "system prompt must be byte-stable across turns"
        );
    }

    #[tokio::test]
    async fn per_run_generation_override_rides_the_request() {
        let entity = make_entity("You are a coder.").await;
        let entity = entity.with_generation(Some(wf_types::llm::generation::LlmGenerationParams {
            thinking: Some(wf_types::llm::generation::LlmThinkingConfig {
                level: Some(wf_types::llm::generation::ThinkingLevel::High),
                ..Default::default()
            }),
            ..Default::default()
        }));
        let request = build_agent_request(&entity, &make_registry(), false, None, None)
            .await
            .expect("request must build");
        assert_eq!(
            request
                .generation
                .as_ref()
                .and_then(|generation| generation.thinking_level()),
            Some(wf_types::llm::generation::ThinkingLevel::High)
        );
        assert_eq!(request.profile_id, "mock");
    }

    #[test]
    fn project_instructions_drift_detects_disk_change() {
        let root = tempfile::tempdir().expect("tempdir");
        let repo = root.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).expect("git dir");
        std::fs::write(repo.join("AGENTS.md"), "rules v1").expect("write instructions");
        let frozen_text =
            wf_execution_shared::agent_prompt::project_instructions::load_project_instructions(
                &repo,
            )
            .expect("instructions present");
        let frozen_hash = wf_execution_shared::agent_prompt::prompt_header_hash(&frozen_text);
        let signature = |path: &std::path::Path| {
            wf_execution_shared::agent_prompt::project_instructions::project_instruction_signatures(
                path,
            )
        };
        let signatures_before = signature(&repo);
        assert!(!signatures_before.is_empty());
        std::fs::write(repo.join("AGENTS.md"), "rules version two, longer")
            .expect("rewrite instructions");
        let signatures_after = signature(&repo);
        assert_ne!(
            signatures_before, signatures_after,
            "rewriting the file must change its signature"
        );
        let current =
            wf_execution_shared::agent_prompt::project_instructions::load_project_instructions(
                &repo,
            )
            .expect("instructions present after rewrite");
        assert_ne!(
            wf_execution_shared::agent_prompt::prompt_header_hash(&current),
            frozen_hash,
            "rewritten instructions must hash differently"
        );
        assert!(drift_note_text().contains("next task boundary"));
    }

    #[tokio::test]
    async fn config_rendered_block_wins_over_builtin_generation() {
        let entity = make_entity("You are a coder.").await;
        let custom = "Discoverable tools:\n- web_search (custom block)".to_string();
        let request = build_agent_request(&entity, &make_registry(), false, None, Some(&custom))
            .await
            .expect("request must build");
        let text = system_text(&request);
        assert!(text.contains("custom block"), "custom block used: {text}");
    }

    #[tokio::test]
    async fn skill_cap_narrows_frozen_snapshot_exposure() {
        let id = format!("skill-cap-request-{}", wf_common::generate_id());
        let names = vec![
            "read_file".to_string(),
            "execute_command".to_string(),
            "skill".to_string(),
        ];
        let entity = AgentLoopEntity::new(wf_types::Id::from(id.clone()))
            .with_model("mock".to_string())
            .with_available_tool_names(names.clone())
            .with_initial_tool_names(names.clone());
        let registry = ToolRegistry::new();
        for name in &names {
            registry.register_tool(make_tool(name, name));
        }
        let full = wf_tools::resolve_tool_exposure(ExposureInput {
            registry: &registry,
            available: wf_tools::AvailablePool::from_option(Some(names.as_slice())),
            initial_names: &names,
            discoverable_names: &[],
            hidden_names: &[],
            enable_general_tool: Some(false),
            activated_tools: &Default::default(),
            exposure_overrides: &Default::default(),
            tool_cap: None,
        });
        entity.set_tool_snapshot(crate::tool_snapshot::ToolSnapshot::from_resolution(&full));
        wf_tools::record_skill_tool_cap(&id, Some(&["read_file".to_string()]));

        let request = build_agent_request(&entity, &registry, false, None, None)
            .await
            .expect("request must build");
        let names: Vec<String> = request
            .tools
            .as_ref()
            .expect("tools present")
            .iter()
            .map(|tool| tool.name.clone())
            .collect();
        assert_eq!(names, vec!["read_file".to_string(), "skill".to_string()]);
        wf_tools::clear_skill_tool_cap(&id);
    }
}
