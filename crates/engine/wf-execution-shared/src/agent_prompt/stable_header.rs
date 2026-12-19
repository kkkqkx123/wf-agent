use std::collections::HashMap;

use serde_json::Value;
use wf_core::registry::Registry;
use wf_resource::registry::ResourceRegistries;

use super::prompt_update::PromptCandidateSource;
use super::runtime_context::{RuntimeContext, RuntimeSection};
use super::variables::PromptEnvironment;

/// Full stable-header assembly output: header text, base-prompt source,
/// per-section fingerprints for the instruction sections, and the
/// runtime sections delivered through tail declarations.
pub struct StableHeaderAssembly {
    pub header: Option<String>,
    pub source: PromptCandidateSource,
    pub section_fingerprints: HashMap<String, String>,
    pub runtime_context: RuntimeContext,
}

/// Build the stable system header. Returns `None` when no base prompt and no
/// instruction-bearing dynamic section is configured.
pub fn build_stable_header(
    agent_config: Option<&wf_types::agent::AgentConfig>,
    env: &PromptEnvironment,
    available: wf_tools::tool_exposure::AvailablePool<'_>,
    working_directory: Option<&str>,
) -> Option<String> {
    build_stable_header_with_source(agent_config, env, available, working_directory).0
}

/// Build the stable header together with the base prompt's candidate
/// source, so boundary detection can tell a deleted template from a
/// render failure or an unconfigured assembly. Instruction-bearing
/// dynamic sections can still form a header when the base is absent;
/// the source then only matters through the rendered candidate text.
pub fn build_stable_header_with_source(
    agent_config: Option<&wf_types::agent::AgentConfig>,
    env: &PromptEnvironment,
    available: wf_tools::tool_exposure::AvailablePool<'_>,
    working_directory: Option<&str>,
) -> (Option<String>, PromptCandidateSource) {
    let assembly = build_stable_header_full(agent_config, env, available, working_directory);
    (assembly.header, assembly.source)
}

/// Full assembly: header text, base-prompt source, per-section
/// content fingerprints for the instruction sections, and runtime
/// sections. A configured base prompt that failed to render
/// invalidates the whole header candidate (instruction sections never
/// form a header on their own in that case); runtime sections are
/// assembled independently and still declared. A missing template
/// keeps its source so detection can tell deletion from a dynamic-only
/// assembly.
pub fn build_stable_header_full(
    agent_config: Option<&wf_types::agent::AgentConfig>,
    env: &PromptEnvironment,
    available: wf_tools::tool_exposure::AvailablePool<'_>,
    working_directory: Option<&str>,
) -> StableHeaderAssembly {
    let template_metrics = env.template_metrics();
    let (base, source) = resolve_configured_system_prompt_with_source(
        agent_config,
        env.resource_registries,
        template_metrics.as_deref(),
    );
    let runtime_context = build_runtime_context(agent_config, env, available, working_directory);
    if base.is_none() && source == PromptCandidateSource::RenderFailed {
        return StableHeaderAssembly {
            header: None,
            source,
            section_fingerprints: HashMap::new(),
            runtime_context,
        };
    }
    let (dynamic, mut fingerprints) =
        build_instruction_dynamic_context(agent_config, working_directory);
    let base = base.map(|text| strip_skill_metadata_placeholder(&text));
    if let Some(ref base_text) = base {
        fingerprints.insert(
            "base".to_string(),
            super::prompt_update::prompt_header_hash(base_text),
        );
    }
    let prompt = match (base, dynamic) {
        (Some(sp), Some(block)) => Some(format!("{}\n\n{}", block, sp)),
        (Some(sp), None) => Some(sp),
        (None, block) => block,
    };
    let Some(prompt) = prompt else {
        return StableHeaderAssembly {
            header: None,
            source,
            section_fingerprints: HashMap::new(),
            runtime_context,
        };
    };
    let effective_source = match source {
        PromptCandidateSource::NotConfigured => PromptCandidateSource::Present,
        other => other,
    };
    StableHeaderAssembly {
        header: Some(prompt),
        source: effective_source,
        section_fingerprints: fingerprints,
        runtime_context,
    }
}

/// Skill metadata moved to runtime declarations; the inline anchor in a
/// base prompt is removed so no literal marker reaches the model.
fn strip_skill_metadata_placeholder(text: &str) -> String {
    text.replace(wf_tools::skill::SKILLS_METADATA_PLACEHOLDER, "")
}

fn resolve_configured_system_prompt_with_source(
    agent_config: Option<&wf_types::agent::AgentConfig>,
    regs: Option<&ResourceRegistries>,
    template_metrics: Option<&wf_metrics::TemplateMetricsCollector>,
) -> (Option<String>, PromptCandidateSource) {
    let Some(config) = agent_config else {
        return (None, PromptCandidateSource::NotConfigured);
    };
    resolve_system_prompt_with_source(
        config.system_prompt.as_deref(),
        config.system_prompt_template_id.as_deref(),
        config.system_prompt_template_variables.as_ref(),
        regs,
        template_metrics,
    )
}

/// Shared system prompt resolution with agent-loop priority: inline text
/// wins without rendering, otherwise the template reference renders through
/// the shared registry. Model-bound entry with shape checks and residual
/// denial, so partial prompts never reach the model. Inline text carrying
/// placeholder shapes stays literal by design; interpolation needs a
/// template reference. Single home for both the agent assembly and the
/// lightweight model node so the two entries cannot drift.
pub fn resolve_system_prompt_text(
    system_prompt: Option<&str>,
    template_id: Option<&str>,
    variables: Option<&HashMap<String, Value>>,
    regs: Option<&ResourceRegistries>,
    template_metrics: Option<&wf_metrics::TemplateMetricsCollector>,
) -> Option<String> {
    resolve_system_prompt_with_source(
        system_prompt,
        template_id,
        variables,
        regs,
        template_metrics,
    )
    .0
}

/// Source-aware variant of [`resolve_system_prompt_text`]: a
/// configured template id whose template is absent from the registry
/// (and renders nothing, built-in fallback included) reports
/// `MissingTemplate`; a registered template that fails to render
/// reports `RenderFailed`. Inline text and successful renders are
/// `Present`.
pub fn resolve_system_prompt_with_source(
    system_prompt: Option<&str>,
    template_id: Option<&str>,
    variables: Option<&HashMap<String, Value>>,
    regs: Option<&ResourceRegistries>,
    template_metrics: Option<&wf_metrics::TemplateMetricsCollector>,
) -> (Option<String>, PromptCandidateSource) {
    if let Some(sp) = system_prompt {
        if template_id.is_some() {
            tracing::warn!(
                "both inline system_prompt and system_prompt_template_id are set; inline text wins and the template reference is ignored"
            );
        }
        if sp.contains("{{") {
            tracing::warn!(
                "inline system_prompt contains placeholder shapes but inline text is never rendered; use system_prompt_template_id for interpolation"
            );
        }
        return (Some(sp.to_string()), PromptCandidateSource::Present);
    }
    let Some(template_id) = template_id else {
        return (None, PromptCandidateSource::NotConfigured);
    };
    let Some(regs) = regs else {
        tracing::warn!(
            template_id,
            "system prompt template configured but no resource registries are available to render it"
        );
        return (None, PromptCandidateSource::RenderFailed);
    };
    let empty = HashMap::new();
    let variables = variables.unwrap_or(&empty);
    match wf_resource::render_template_for_model(regs, template_id, variables, template_metrics) {
        Some(text) => (Some(text), PromptCandidateSource::Present),
        None => {
            use wf_core::registry::Registry as _;
            if regs.templates.has(template_id) {
                (None, PromptCandidateSource::RenderFailed)
            } else {
                (None, PromptCandidateSource::MissingTemplate)
            }
        }
    }
}

fn pool_has_tool(
    available: wf_tools::tool_exposure::AvailablePool<'_>,
    registry: Option<&wf_tools::registry::ToolRegistry>,
    name: &str,
) -> bool {
    match available {
        wf_tools::tool_exposure::AvailablePool::Explicit(names) => {
            names.iter().any(|candidate| candidate == name)
        }
        wf_tools::tool_exposure::AvailablePool::Unset => registry
            .map(|registry| registry.list_tools().iter().any(|tool| tool.name == name))
            .unwrap_or(false),
    }
}

fn pool_has_mcp_tools(
    available: wf_tools::tool_exposure::AvailablePool<'_>,
    registry: Option<&wf_tools::registry::ToolRegistry>,
) -> bool {
    match available {
        wf_tools::tool_exposure::AvailablePool::Explicit(names) => names
            .iter()
            .any(|name| name == "use_mcp" || name.starts_with("mcp_")),
        wf_tools::tool_exposure::AvailablePool::Unset => registry
            .map(|registry| {
                registry
                    .list_tools()
                    .iter()
                    .any(|tool| tool.name == "use_mcp" || tool.name.starts_with("mcp_"))
            })
            .unwrap_or(false),
    }
}

/// Instruction-bearing dynamic sections of the stable header: configured
/// custom sections (sorted) and the project instruction chain. Runtime
/// state never enters here.
fn build_instruction_dynamic_context(
    agent_config: Option<&wf_types::agent::AgentConfig>,
    working_directory: Option<&str>,
) -> (Option<String>, HashMap<String, String>) {
    let Some(dyn_cfg) = agent_config.and_then(|c| c.dynamic_context.as_ref()) else {
        return (None, HashMap::new());
    };
    let has_custom = dyn_cfg
        .custom_sections
        .as_ref()
        .map(|m| !m.is_empty())
        .unwrap_or(false);
    let include_project = dyn_cfg.include_project_instructions.unwrap_or(false);
    if !has_custom && !include_project {
        return (None, HashMap::new());
    }

    let mut fingerprints: HashMap<String, String> = HashMap::new();
    let mut system_cfg = wf_resource::SystemConfig {
        include_env: false,
        include_skills: false,
        include_workflows: false,
        skills: Vec::new(),
        workflows: Vec::new(),
        custom_sections: Vec::new(),
        working_directory: None,
    };
    if let Some(ref sections) = dyn_cfg.custom_sections {
        let mut sorted: Vec<(String, String)> = sections
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        sorted.sort_by(|a, b| a.0.cmp(&b.0));
        for (key, value) in &sorted {
            fingerprints.insert(
                format!("custom:{key}"),
                super::prompt_update::prompt_header_hash(value),
            );
        }
        system_cfg.custom_sections = sorted;
    }
    if include_project {
        // One ordered section, appended after the configured custom
        // sections: their HashMap iteration order is unstable, so the
        // instructions must not ride inside that map. No workdir means
        // no instructions — never the process cwd, matching the
        // working-directory semantics of the environment section.
        if let Some(workdir) = working_directory {
            if let Some(instructions) = super::project_instructions::load_project_instructions(
                std::path::Path::new(workdir),
            ) {
                fingerprints.insert(
                    "project_instructions".to_string(),
                    super::prompt_update::prompt_header_hash(&instructions),
                );
                system_cfg
                    .custom_sections
                    .push(("project_instructions".to_string(), instructions));
            }
        }
    }

    let rendered = wf_resource::build_system_context(&system_cfg);
    if rendered.is_empty() {
        (None, HashMap::new())
    } else {
        (Some(rendered), fingerprints)
    }
}

/// Runtime sections declared through tail user messages: environment,
/// static skill and workflow lists, skill metadata, and MCP summary.
/// Order is fixed so repeated renders stay byte-stable.
fn build_runtime_context(
    agent_config: Option<&wf_types::agent::AgentConfig>,
    env: &PromptEnvironment,
    available: wf_tools::tool_exposure::AvailablePool<'_>,
    working_directory: Option<&str>,
) -> RuntimeContext {
    let dyn_cfg = agent_config.and_then(|c| c.dynamic_context.as_ref());
    let mut sections: Vec<RuntimeSection> = Vec::new();

    if dyn_cfg
        .and_then(|cfg| cfg.include_environment_info)
        .unwrap_or(false)
    {
        let env_only = wf_resource::SystemConfig {
            include_env: true,
            include_skills: false,
            include_workflows: false,
            skills: Vec::new(),
            workflows: Vec::new(),
            custom_sections: Vec::new(),
            working_directory: working_directory.map(str::to_string),
        };
        let rendered = wf_resource::build_system_context(&env_only);
        if !rendered.is_empty() {
            sections.push(RuntimeSection {
                key: "environment".to_string(),
                content: rendered,
            });
        }
    }

    if dyn_cfg.and_then(|cfg| cfg.include_skills).unwrap_or(false) {
        // Progressive disclosure wins: when the `skill` tool is available,
        // skill presentation moves to the skill metadata section so skills
        // are never announced twice.
        let progressive_disclosure = pool_has_tool(available, env.tool_registry, "skill");
        if !progressive_disclosure {
            if let Some(loader) = env
                .tool_registry
                .and_then(|registry| registry.skill_loader())
            {
                let mut skills: Vec<String> = loader
                    .get_enabled_skills()
                    .into_iter()
                    .map(|s| format!("{}: {}", s.name, s.description))
                    .collect();
                skills.sort();
                if !skills.is_empty() {
                    let cfg = wf_resource::SystemConfig {
                        include_env: false,
                        include_skills: true,
                        include_workflows: false,
                        skills,
                        workflows: Vec::new(),
                        custom_sections: Vec::new(),
                        working_directory: None,
                    };
                    let rendered = wf_resource::build_system_context(&cfg);
                    if !rendered.is_empty() {
                        sections.push(RuntimeSection {
                            key: "skills".to_string(),
                            content: rendered,
                        });
                    }
                }
            }
        }
    }

    if dyn_cfg
        .and_then(|cfg| cfg.include_workflows)
        .unwrap_or(false)
    {
        if let Some(regs) = env.resource_registries {
            let mut workflows: Vec<String> = regs
                .workflows
                .list()
                .iter()
                .filter_map(|key| regs.workflows.get(key))
                .map(|template| {
                    if template.description.is_empty() {
                        template.name.clone()
                    } else {
                        format!("{}: {}", template.name, template.description)
                    }
                })
                .collect();
            workflows.sort();
            if !workflows.is_empty() {
                let cfg = wf_resource::SystemConfig {
                    include_env: false,
                    include_skills: false,
                    include_workflows: true,
                    skills: Vec::new(),
                    workflows,
                    custom_sections: Vec::new(),
                    working_directory: None,
                };
                let rendered = wf_resource::build_system_context(&cfg);
                if !rendered.is_empty() {
                    sections.push(RuntimeSection {
                        key: "workflows".to_string(),
                        content: rendered,
                    });
                }
            }
        }
    }

    let has_skill_tool = pool_has_tool(available, env.tool_registry, "skill");
    if has_skill_tool {
        if let Some(loader) = env
            .tool_registry
            .and_then(|registry| registry.skill_loader())
        {
            let enabled = loader.get_enabled_skills();
            if !enabled.is_empty() {
                let block = wf_tools::skill::generate_skill_metadata_prompt(&enabled);
                if !block.is_empty() {
                    sections.push(RuntimeSection {
                        key: "skill_metadata".to_string(),
                        content: wf_resource::dynamic::wrap_section("skill_metadata", &block),
                    });
                }
            }
        }
    }

    let has_mcp_tools = pool_has_mcp_tools(available, env.tool_registry);
    if has_mcp_tools {
        if let Some(manager) = env
            .tool_registry
            .and_then(|registry| registry.mcp_manager())
        {
            let provider = wf_tools::mcp::McpToolsDynamicContextProvider::new((*manager).clone());
            let generated =
                provider.generate_context(&wf_tools::mcp::McpToolsContextOptions::default());
            if generated.has_servers && !generated.content.is_empty() {
                sections.push(RuntimeSection {
                    key: "mcp".to_string(),
                    content: wf_resource::dynamic::wrap_section("mcp", &generated.content),
                });
            }
        }
    }

    RuntimeContext { sections }
}
