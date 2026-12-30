use super::*;
use serde_json::Value;
use std::collections::HashMap;
use wf_resource::registry::ResourceRegistries;
use wf_tools::registry::ToolRegistry;

fn agent_config_with(json: serde_json::Value) -> wf_types::agent::AgentConfig {
    serde_json::from_value(json).expect("agent config")
}

/// A per-test skill directory (tag-suffixed, like the repo-wide temp dir
/// convention) so parallel tests never share or wipe each other's path.
fn registry_with_one_skill(tag: &str) -> (std::path::PathBuf, ToolRegistry) {
    let dir = std::env::temp_dir().join(format!("wf-stable-skills-{}-{}", tag, std::process::id()));
    let skill_dir = dir.join("demo-skill");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: Demo skill\n---\n\n# Body\n",
    )
    .unwrap();
    let loader = std::sync::Arc::new(wf_tools::skill::SkillLoader::new(
        wf_types::skill::SkillConfig {
            paths: vec![dir.to_string_lossy().to_string()],
            auto_scan: Some(true),
        },
    ));
    assert_eq!(loader.get_enabled_skills().len(), 1);
    let registry = ToolRegistry::new();
    registry.set_skill_loader(loader);
    (dir, registry)
}

fn skills_config() -> wf_types::agent::AgentConfig {
    agent_config_with(serde_json::json!({
        "system_prompt": "base",
        "dynamic_context": {"include_skills": true},
    }))
}

#[test]
fn runtime_context_uses_skill_metadata_when_skill_tool_present() {
    let (dir, registry) = registry_with_one_skill("skill-tool");
    let env = PromptEnvironment::new(None, Some(&registry), None);
    let assembly = build_stable_header_full(
        Some(&skills_config()),
        &env,
        wf_tools::tool_exposure::AvailablePool::Explicit(&["skill".to_string()]),
        None,
    );
    let _ = std::fs::remove_dir_all(&dir);
    let header = assembly.header.expect("header");
    assert_eq!(header, "base", "runtime state stays out of the header");
    let keys: Vec<&str> = assembly
        .runtime_context
        .sections
        .iter()
        .map(|section| section.key.as_str())
        .collect();
    assert_eq!(keys, vec!["skill_metadata"]);
    assert!(assembly.runtime_context.sections[0]
        .content
        .contains("Available skills:"));
}

#[test]
fn runtime_context_keeps_static_skills_without_skill_tool() {
    let (dir, registry) = registry_with_one_skill("no-skill-tool");
    let env = PromptEnvironment::new(None, Some(&registry), None);
    let assembly = build_stable_header_full(
        Some(&skills_config()),
        &env,
        wf_tools::tool_exposure::AvailablePool::Explicit(&[]),
        None,
    );
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(assembly.header.as_deref(), Some("base"));
    let keys: Vec<&str> = assembly
        .runtime_context
        .sections
        .iter()
        .map(|section| section.key.as_str())
        .collect();
    assert_eq!(keys, vec!["skills"]);
    assert!(assembly.runtime_context.sections[0]
        .content
        .contains("<skills>"));
    assert!(!assembly.runtime_context.sections[0]
        .content
        .contains("Available skills:"));
}

#[test]
fn stable_header_prefers_inline_over_template() {
    let regs = ResourceRegistries::new();
    let env = PromptEnvironment::new(Some(&regs), None, None);
    let vars = HashMap::new();
    let config = agent_config_with(serde_json::json!({
        "system_prompt": "inline",
        "system_prompt_template_id": "missing",
    }));
    let assembled = assemble_agent_prompt(
        Some(&config),
        &vars,
        &env,
        wf_tools::tool_exposure::AvailablePool::Explicit(&[]),
        None,
        &[],
    );
    assert_eq!(assembled.stable_header.as_deref(), Some("inline"));
    assert!(assembled.volatile_context.is_none());
}

#[test]
fn stable_header_renders_template_id() {
    use wf_core::registry::MutableRegistry;
    let regs = ResourceRegistries::new();
    regs.templates()
        .register(
            "tpl-1".to_string(),
            std::sync::Arc::new(wf_types::Template {
                id: "tpl-1".into(),
                name: "tpl".into(),
                description: None,
                category: "test".into(),
                content: "hello {{name}}".into(),
                variables: None,
                fragments: None,
            }),
        )
        .unwrap();
    let env = PromptEnvironment::new(Some(&regs), None, None);
    let vars = HashMap::new();
    let config = agent_config_with(serde_json::json!({
        "system_prompt_template_id": "tpl-1",
        "system_prompt_template_variables": {"name": "world"},
    }));
    let assembled = assemble_agent_prompt(
        Some(&config),
        &vars,
        &env,
        wf_tools::tool_exposure::AvailablePool::Explicit(&[]),
        None,
        &[],
    );
    assert_eq!(assembled.stable_header.as_deref(), Some("hello world"));
}

#[test]
fn stable_header_excludes_volatile_time() {
    let env = PromptEnvironment::empty();
    let vars = HashMap::new();
    let config = agent_config_with(serde_json::json!({
        "system_prompt": "base",
        "dynamic_context": {"include_current_time": true},
    }));
    let assembled = assemble_agent_prompt(
        Some(&config),
        &vars,
        &env,
        wf_tools::tool_exposure::AvailablePool::Explicit(&[]),
        None,
        &[],
    );
    assert_eq!(assembled.stable_header.as_deref(), Some("base"));
    let inputs = assembled.volatile_context.expect("volatile inputs");
    let tail = build_volatile_tail_from_inputs(&inputs).expect("tail");
    assert!(tail.contains("Current time:"));
}

#[test]
fn stable_header_reports_execution_workdir() {
    let env = PromptEnvironment::empty();
    let vars = HashMap::new();
    let config = agent_config_with(serde_json::json!({
        "system_prompt": "base",
        "dynamic_context": {"include_environment_info": true},
    }));
    let assembled = assemble_agent_prompt(
        Some(&config),
        &vars,
        &env,
        wf_tools::tool_exposure::AvailablePool::Explicit(&[]),
        Some("/sessions/abc"),
        &[],
    );
    assert_eq!(assembled.stable_header.as_deref(), Some("base"));
    let env_section = assembled
        .runtime_context
        .sections
        .iter()
        .find(|section| section.key == "environment")
        .expect("environment runtime section");
    assert!(env_section
        .content
        .contains("Working directory: /sessions/abc"));
    assert!(assembled.volatile_context.is_none());
}

#[test]
fn volatile_tail_accepts_minimal_todo_shape() {
    let mut vars = HashMap::new();
    vars.insert(
        "todo_list".to_string(),
        serde_json::json!([
            {"content": "write code", "status": "pending"},
            {"content": "ship it", "status": "in_progress"},
        ]),
    );
    let config = agent_config_with(serde_json::json!({
        "dynamic_context": {"include_todo_list": true},
    }));
    let tail = build_volatile_tail(Some(&config), &vars).expect("tail");
    assert!(tail.contains("TODO list:"));
    assert!(tail.contains("write code"));
    assert!(tail.contains("ship it"));
}

#[test]
fn volatile_tail_skips_missing_variable() {
    let vars = HashMap::new();
    let config = agent_config_with(serde_json::json!({
        "dynamic_context": {"include_todo_list": true},
    }));
    assert!(build_volatile_tail(Some(&config), &vars).is_none());
}

#[test]
fn stable_check_ignores_marked_messages() {
    let marked_system = wf_types::message::Message {
        id: "1".into(),
        role: wf_types::message::MessageRole::System,
        content: wf_types::message::MessageContentValue::Text("tail".into()),
        timestamp: 0,
        tool_call_id: None,
        tool_name: None,
        tool_calls: None,
        thinking: None,
        thinking_signature: None,
        metadata: Some(HashMap::from([(
            "type".to_string(),
            Value::String(DYNAMIC_CONTEXT_MESSAGE_TYPE.to_string()),
        )])),
    };
    assert!(!has_stable_system_message(&[marked_system]));
    let plain = stable_system_message("header".into());
    assert!(has_stable_system_message(&[plain]));
}

#[test]
fn import_filter_drops_stale_tails() {
    let tail = dynamic_context_message("old".into());
    let user = wf_types::message::Message {
        id: "u".into(),
        role: wf_types::message::MessageRole::User,
        content: wf_types::message::MessageContentValue::Text("hi".into()),
        timestamp: 0,
        tool_call_id: None,
        tool_name: None,
        tool_calls: None,
        thinking: None,
        thinking_signature: None,
        metadata: None,
    };
    let filtered = strip_dynamic_context_messages(vec![tail, user.clone()]);
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].id, "u");
}

#[test]
fn apply_inserts_header_once_without_volatile_tail() {
    let mut conversation = Vec::new();
    apply_assembled_prompt(
        &mut conversation,
        &AssembledPrompt {
            stable_header: Some("header".into()),
            prompt_source: PromptCandidateSource::Present,
            section_fingerprints: Default::default(),
            provenance: Default::default(),
            runtime_context: Default::default(),
            volatile_context: None,
            notes: Vec::new(),
        },
    );
    assert_eq!(conversation.len(), 1);
    assert_eq!(conversation[0].role, wf_types::message::MessageRole::System);
    assert!(!conversation
        .iter()
        .any(|message| is_dynamic_context_message(message)));
}

#[test]
fn apply_appends_runtime_context_declaration_and_supersedes_it() {
    let runtime = RuntimeContext {
        sections: vec![RuntimeSection {
            key: "environment".to_string(),
            content: "<environment>\nWorking directory: /a\n</environment>".to_string(),
            entries: vec!["Working directory: /a".to_string()],
        }],
    };
    let mut conversation = vec![stable_system_message("header".into())];
    apply_assembled_prompt(
        &mut conversation,
        &AssembledPrompt {
            stable_header: Some("header".into()),
            prompt_source: PromptCandidateSource::Present,
            section_fingerprints: Default::default(),
            provenance: Default::default(),
            runtime_context: runtime.clone(),
            volatile_context: None,
            notes: Vec::new(),
        },
    );
    assert_eq!(conversation.len(), 2);
    assert!(is_runtime_context_message(&conversation[1]));
    assert!(conversation[1]
        .text_content()
        .contains("Working directory: /a"));

    // Unchanged runtime context appends nothing.
    apply_assembled_prompt(
        &mut conversation,
        &AssembledPrompt {
            stable_header: Some("header".into()),
            prompt_source: PromptCandidateSource::Present,
            section_fingerprints: Default::default(),
            provenance: Default::default(),
            runtime_context: runtime,
            volatile_context: None,
            notes: Vec::new(),
        },
    );
    assert_eq!(conversation.len(), 2);

    // Changed runtime context appends an update that names the superseded
    // section and carries the new content; old declarations stay.
    let updated = RuntimeContext {
        sections: vec![RuntimeSection {
            key: "environment".to_string(),
            content: "<environment>\nWorking directory: /b\n</environment>".to_string(),
            entries: vec!["Working directory: /b".to_string()],
        }],
    };
    apply_assembled_prompt(
        &mut conversation,
        &AssembledPrompt {
            stable_header: Some("header".into()),
            prompt_source: PromptCandidateSource::Present,
            section_fingerprints: Default::default(),
            provenance: Default::default(),
            runtime_context: updated,
            volatile_context: None,
            notes: Vec::new(),
        },
    );
    assert_eq!(conversation.len(), 3);
    let update = conversation[2].text_content();
    assert!(update.contains("superseded"));
    assert!(update.contains("environment"));
    // Environment changes notify as a field-level delta against the
    // locked baseline instead of re-emitting the full section.
    assert!(update.contains("Working directory: /a -> /b"), "{update}");
    assert!(update.contains("Execution substrate changed"), "{update}");
    assert!(conversation[1]
        .text_content()
        .contains("Working directory: /a"));

    // Clearing runtime context declares the previous sections unavailable.
    apply_assembled_prompt(
        &mut conversation,
        &AssembledPrompt {
            stable_header: Some("header".into()),
            prompt_source: PromptCandidateSource::Present,
            section_fingerprints: Default::default(),
            provenance: Default::default(),
            runtime_context: RuntimeContext::default(),
            volatile_context: None,
            notes: Vec::new(),
        },
    );
    assert_eq!(conversation.len(), 4);
    let removal = conversation[3].text_content();
    assert!(removal.contains("Unavailable"));
    assert!(removal.contains("environment"));
}

#[test]
fn apply_refreshes_stale_header_in_place() {
    let mut conversation = vec![stable_system_message("old".into())];
    apply_assembled_prompt(
        &mut conversation,
        &AssembledPrompt {
            stable_header: Some("new".into()),
            prompt_source: PromptCandidateSource::Present,
            section_fingerprints: Default::default(),
            provenance: Default::default(),
            runtime_context: Default::default(),
            volatile_context: None,
            notes: Vec::new(),
        },
    );
    // Replacement stamps the new hash and carries the boundary note
    // next to the header so the model can reconcile earlier history.
    assert_eq!(conversation.len(), 2);
    assert_eq!(conversation[0].text_content(), "new");
    assert!(is_incremental_note(&conversation[1]));
    assert_eq!(note_key(&conversation[1]), Some(PROMPT_UPDATE_NOTE_KEY));
}

#[test]
fn workflow_and_direct_variable_sources_agree() {
    let config = agent_config_with(serde_json::json!({
        "system_prompt": "base",
        "dynamic_context": {"include_todo_list": true},
    }));
    let todo = serde_json::json!([
        {"content": "write code", "status": "pending"},
    ]);
    let mut map_vars = HashMap::new();
    map_vars.insert("todo_list".to_string(), todo.clone());
    let dash_vars = std::sync::Arc::new(dashmap::DashMap::new());
    dash_vars.insert("todo_list".to_string(), todo);
    let node_ctx = crate::context::NodeExecutionContext::new(
        "exec".into(),
        "node".into(),
        wf_types::node::StaticNodeType::AgentLoop,
        serde_json::Value::Null,
        dash_vars,
    );
    let from_map = build_volatile_tail(Some(&config), &map_vars).expect("map tail");
    let from_node = build_volatile_tail(Some(&config), &node_ctx).expect("node tail");
    assert_eq!(from_map, from_node);
    let env = PromptEnvironment::empty();
    let stable_map = build_stable_header(
        Some(&config),
        &env,
        wf_tools::tool_exposure::AvailablePool::Explicit(&[]),
        None,
    );
    let stable_node = build_stable_header(
        Some(&config),
        &env,
        wf_tools::tool_exposure::AvailablePool::Explicit(&[]),
        None,
    );
    assert_eq!(stable_map, stable_node);
    assert!(!stable_map.unwrap().contains("TODO"));
}

#[test]
fn authorization_note_honors_disclosure() {
    use wf_types::tool::path_grant::{
        AuthorizationState, PathDisclosure, PathGrant, PathGrantOperation,
    };
    let grant = |disclosure| PathGrant {
        pattern: "/home/user/.config".to_string(),
        operation: PathGrantOperation::Write,
        preset: Some("user_config".to_string()),
        checkpointed: false,
        ttl_secs: None,
        issued_at_ms: None,
        disclosure,
    };

    let paths = AuthorizationState::from_grants(vec![grant(PathDisclosure::Paths)]);
    let note = authorization_note(&paths).expect("paths disclosure emits a note");
    assert!(note.text.contains("/home/user/.config"));

    let categories = AuthorizationState::from_grants(vec![grant(PathDisclosure::Category)]);
    let note = authorization_note(&categories).expect("category disclosure emits a note");
    assert!(!note.text.contains("/home/user/.config"));
    assert!(note.text.contains("user_config"));

    let hidden = AuthorizationState::from_grants(vec![grant(PathDisclosure::None)]);
    assert!(authorization_note(&hidden).is_none());
}

#[test]
fn apply_replaces_notes_instead_of_accumulating() {
    let mut conversation = vec![incremental_note_message(&IncrementalNote::inline(
        AUTHORIZATION_NOTE_KEY,
        "old",
    ))];
    apply_assembled_prompt(
        &mut conversation,
        &AssembledPrompt {
            stable_header: None,
            prompt_source: PromptCandidateSource::NotConfigured,
            section_fingerprints: Default::default(),
            provenance: Default::default(),
            runtime_context: Default::default(),
            volatile_context: None,
            notes: vec![IncrementalNote::inline(AUTHORIZATION_NOTE_KEY, "new")],
        },
    );
    assert_eq!(conversation.len(), 1);
    assert_eq!(conversation[0].text_content(), "new");
    assert!(is_incremental_note(&conversation[0]));
}

#[test]
fn prompt_update_detection_skips_first_assembly_and_identical_renders() {
    assert!(detect_prompt_update(None, "candidate").is_none());
    assert!(detect_prompt_update(Some("same"), "same").is_none());
    let proposal = detect_prompt_update(Some("old line\nkeep"), "new line\nkeep")
        .expect("changed render proposes");
    assert_eq!(proposal.added_lines, 1);
    assert_eq!(proposal.removed_lines, 1);
    assert_ne!(proposal.active_hash, proposal.candidate_hash);
}

#[test]
fn keep_active_preserves_existing_header_without_storing_tail() {
    let mut conversation = vec![stable_system_message("active".into())];
    apply_assembled_prompt_with_adoption(
        &mut conversation,
        &AssembledPrompt {
            stable_header: Some("candidate".into()),
            prompt_source: PromptCandidateSource::Present,
            section_fingerprints: Default::default(),
            provenance: Default::default(),
            runtime_context: Default::default(),
            volatile_context: None,
            notes: Vec::new(),
        },
        HeaderAdoption::KeepActive,
    );
    assert_eq!(conversation[0].text_content(), "active");
    assert!(!conversation.iter().any(|m| is_incremental_note(m)));
    assert!(!conversation
        .iter()
        .any(|message| is_dynamic_context_message(message)));
    // The kept header still carries its provenance stamp.
    assert_eq!(
        conversation[0]
            .metadata
            .as_ref()
            .and_then(|meta| meta.get("prompt_hash"))
            .and_then(|value| value.as_str()),
        Some(prompt_header_hash("active").as_str())
    );
}

#[test]
fn remove_active_drops_header_and_carries_removal_note() {
    let mut conversation = vec![
        stable_system_message("active".into()),
        wf_types::message::Message::user_text("task".into()),
    ];
    apply_assembled_prompt_with_adoption(
        &mut conversation,
        &AssembledPrompt {
            stable_header: None,
            prompt_source: PromptCandidateSource::MissingTemplate,
            section_fingerprints: Default::default(),
            provenance: Default::default(),
            runtime_context: Default::default(),
            volatile_context: None,
            notes: Vec::new(),
        },
        HeaderAdoption::RemoveActive,
    );
    assert!(!has_stable_system_message(&conversation));
    let note = conversation
        .iter()
        .find(|m| is_incremental_note(m))
        .expect("removal note carried");
    assert_eq!(note.text_content(), PROMPT_UPDATE_REMOVAL_NOTE_TEXT);
    assert!(conversation.iter().any(|m| m.text_content() == "task"));
}

#[test]
fn adopt_without_candidate_never_removes_header() {
    // Historical default entry: a missing candidate under Adopt
    // keeps the carried header; only RemoveActive drops it.
    let mut conversation = vec![stable_system_message("active".into())];
    apply_assembled_prompt_with_adoption(
        &mut conversation,
        &AssembledPrompt {
            stable_header: None,
            prompt_source: PromptCandidateSource::RenderFailed,
            section_fingerprints: Default::default(),
            provenance: Default::default(),
            runtime_context: Default::default(),
            volatile_context: None,
            notes: Vec::new(),
        },
        HeaderAdoption::Adopt,
    );
    assert_eq!(conversation[0].text_content(), "active");
}

#[test]
fn render_failed_base_discards_dynamic_only_candidate() {
    use wf_core::registry::MutableRegistry;
    let regs = ResourceRegistries::new();
    regs.templates()
        .register(
            "tpl-fail".to_string(),
            std::sync::Arc::new(wf_types::Template {
                id: "tpl-fail".into(),
                name: "tpl".into(),
                description: None,
                category: "test".into(),
                content: "hello {{missing}}".into(),
                variables: None,
                fragments: None,
            }),
        )
        .unwrap();
    let env = PromptEnvironment::new(Some(&regs), None, None);
    let vars = HashMap::new();
    let config = agent_config_with(serde_json::json!({
        "system_prompt_template_id": "tpl-fail",
        "dynamic_context": {"include_environment_info": true},
    }));
    let assembled = assemble_agent_prompt(
        Some(&config),
        &vars,
        &env,
        wf_tools::tool_exposure::AvailablePool::Explicit(&[]),
        Some("/tmp"),
        &[],
    );
    assert_eq!(assembled.stable_header, None);
    assert_eq!(assembled.prompt_source, PromptCandidateSource::RenderFailed);
}

#[test]
fn custom_sections_render_in_sorted_order_across_reparses() {
    let env = PromptEnvironment::empty();
    let vars = HashMap::new();
    let mut headers = Vec::new();
    let mut fingerprints = Vec::new();
    for _ in 0..2 {
        let config = agent_config_with(serde_json::json!({
            "system_prompt": "base",
            "dynamic_context": {
                "custom_sections": {"zeta": "Z", "alpha": "A", "mid": "M"}
            },
        }));
        let assembled = assemble_agent_prompt(
            Some(&config),
            &vars,
            &env,
            wf_tools::tool_exposure::AvailablePool::Explicit(&[]),
            None,
            &[],
        );
        headers.push(assembled.stable_header.clone().expect("header"));
        fingerprints.push(assembled.section_fingerprints.clone());
    }
    assert_eq!(headers[0], headers[1]);
    assert_eq!(fingerprints[0], fingerprints[1]);
    let header = &headers[0];
    let alpha = header.find("<alpha>").expect("alpha section");
    let mid = header.find("<mid>").expect("mid section");
    let zeta = header.find("<zeta>").expect("zeta section");
    assert!(alpha < mid && mid < zeta, "{header}");
    assert!(fingerprints[0].contains_key("custom:alpha"));
}

#[test]
fn trailing_volatile_tail_is_not_preserved_as_fresh() {
    let user = wf_types::message::Message::user_text("hi".to_string());
    let mut stale = wf_types::message::Message::user_text("old tail".to_string());
    stale.metadata = Some(HashMap::from([(
        "type".to_string(),
        Value::String(DYNAMIC_CONTEXT_MESSAGE_TYPE.to_string()),
    )]));
    let filtered = strip_dynamic_context_messages(vec![user.clone(), stale]);
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].text_content(), "hi");
}

#[test]
fn cosmetic_only_classification_ignores_section_metadata() {
    let whitespace = detect_prompt_update_detailed(
        Some("header  \n"),
        &HashMap::new(),
        Some("header"),
        &HashMap::new(),
        PromptCandidateSource::Present,
    )
    .expect("proposal");
    assert!(whitespace.cosmetic_only);

    let real = detect_prompt_update_detailed(
        Some("<environment>old</environment>"),
        &HashMap::from([("environment".to_string(), "old".to_string())]),
        Some("<environment>new</environment>"),
        &HashMap::from([("environment".to_string(), "hash".to_string())]),
        PromptCandidateSource::Present,
    )
    .expect("proposal");
    assert!(
        !real.cosmetic_only,
        "real content change must never sync silently as cosmetic"
    );
    assert_eq!(real.changed_sections, vec!["environment".to_string()]);
}

#[test]
fn prompt_update_decision_parsing_fails_closed() {
    assert_eq!(
        parse_prompt_update_decision(&serde_json::json!({"decision": "apply"})),
        HeaderAdoption::Adopt
    );
    assert_eq!(
        parse_prompt_update_decision(&serde_json::json!("apply")),
        HeaderAdoption::Adopt
    );
    assert_eq!(
        parse_prompt_update_decision(&serde_json::json!({"decision": "defer"})),
        HeaderAdoption::KeepActive
    );
    assert_eq!(
        parse_prompt_update_decision(&serde_json::json!({"decision": 1})),
        HeaderAdoption::KeepActive
    );
    assert_eq!(
        parse_prompt_update_decision(&Value::Null),
        HeaderAdoption::KeepActive
    );
}
