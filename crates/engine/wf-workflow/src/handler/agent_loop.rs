use async_trait::async_trait;
use serde_json::Value;
use std::sync::Arc;

use wf_agent::registry::AgentLoopRegistry;
use wf_execution_shared::context::{NodeExecutionContext, NodeExecutionResult};
use wf_llm::LlmGateway;
use wf_tools::callback::{AgentLoopConfig, AgentLoopInput};
use wf_types::node::StaticNodeType;

use crate::error::WorkflowResult;
use crate::handler::NodeHandler;

pub(crate) mod conversation;
pub(crate) mod coordinator;
pub(crate) mod prompt_adoption;
pub(crate) mod settings;
pub(crate) mod stream;

pub struct AgentLoopHandler {
    gateway: Arc<LlmGateway>,
    /// Shared agent loop registry: nested loops register through its capacity
    /// gate so they become addressable at runtime. Propagated structurally —
    /// the handler map is cloned wholesale into every child execution.
    agent_loop_registry: Option<Arc<AgentLoopRegistry>>,
}

impl AgentLoopHandler {
    pub fn new(gateway: Arc<LlmGateway>) -> Self {
        Self {
            gateway,
            agent_loop_registry: None,
        }
    }

    /// Attach the shared agent loop registry (`None` leaves the handler
    /// without runtime registration, standalone mode).
    pub fn with_agent_loop_registry_opt(
        mut self,
        registry: Option<Arc<AgentLoopRegistry>>,
    ) -> Self {
        self.agent_loop_registry = registry;
        self
    }
}

#[async_trait]
impl NodeHandler for AgentLoopHandler {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::AgentLoop
    }

    async fn execute(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
        self.execute_inner(ctx).await.map_err(Into::into)
    }
}

/// Record (debug level) that the registered template body drifted
/// from the frozen header's provenance within this execution. The
/// frozen text stays authoritative; the record only makes the
/// divergence visible without re-rendering.
fn note_frozen_template_drift(
    ctx: &NodeExecutionContext,
    agent_config: Option<&wf_types::agent::AgentConfig>,
    frozen_provenance: &wf_execution_shared::agent_prompt::PromptProvenance,
) {
    use wf_core::registry::Registry as _;
    let Some(template_id) =
        agent_config.and_then(|config| config.system_prompt_template_id.as_deref())
    else {
        return;
    };
    let Some(frozen_hash) = frozen_provenance.template_hash.as_deref() else {
        return;
    };
    let Some(current) = ctx
        .resource_registries
        .as_deref()
        .and_then(|regs| regs.templates.get(template_id))
    else {
        return;
    };
    let current_hash = wf_execution_shared::agent_prompt::prompt_header_hash(&current.content);
    if current_hash != frozen_hash {
        tracing::debug!(
            node_id = %ctx.node_id,
            template_id,
            "template body drifted within this execution; frozen header retained until the execution stops"
        );
    }
}

impl AgentLoopHandler {
    /// Orchestrate a single `AGENT_LOOP` execution: load static settings,
    /// assemble the stable system header and the volatile tail through the
    /// shared prompt module, normalize the inbound conversation, build the
    /// coordinator and loop config, then run the blocking or streaming path.
    /// The header seeds a leading system message once so the request prefix
    /// stays cacheable; volatile data travels as a separate marked user
    /// message and the user task stays pure user input.
    async fn execute_inner(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> WorkflowResult<NodeExecutionResult> {
        let settings = settings::load_settings(ctx, &self.gateway)?;
        let agent_config = settings.agent_config();
        if matches!(
            settings.action_policy,
            wf_types::agent::config::AgentActionPolicy::Decision
        ) {
            tracing::debug!(
                node_id = %ctx.node_id,
                has_decision_profile = settings.decision_policy.as_ref().and_then(|p| p.decision_profile_id.as_ref()).is_some(),
                "agent loop parsed a decision action policy; the chat tool-call loop still drives execution"
            );
        }

        let env = wf_execution_shared::agent_prompt::PromptEnvironment::new(
            ctx.resource_registries.as_deref(),
            ctx.tool_registry.as_deref(),
            ctx.metrics.as_deref(),
        );
        let prompt_workdir = wf_execution_shared::agent_prompt::normalize_prompt_workdir(
            ctx.file_scope
                .as_ref()
                .and_then(|scope| scope.workdir.as_deref()),
        );
        // Freeze identity is computed before assembly so a frozen hit
        // can skip stable-header rendering (and its file reads)
        // entirely; runtime declarations still assemble per node.
        let source_fingerprint = prompt_adoption::canonical_source_fingerprint(
            settings.agent_config(),
            prompt_workdir.as_deref(),
            settings.available_is_unset,
            &settings.available_tool_names,
            &settings.initial_tool_names,
            &settings.discoverable_tool_names,
            &settings.hidden_tool_names,
        );
        let frozen_hit = prompt_adoption::frozen_header_hit(ctx, &source_fingerprint);
        if let Some(hit) = &frozen_hit {
            note_frozen_template_drift(ctx, agent_config, &hit.provenance);
        }
        let env = if frozen_hit.is_some() {
            env.with_skip_stable_header(true)
        } else {
            env
        };
        let mut assembled = wf_execution_shared::agent_prompt::assemble_agent_prompt(
            agent_config,
            &*ctx,
            &env,
            if settings.available_is_unset {
                wf_tools::tool_exposure::AvailablePool::Unset
            } else {
                wf_tools::tool_exposure::AvailablePool::Explicit(
                    settings.available_tool_names.as_slice(),
                )
            },
            prompt_workdir.as_deref(),
            ctx.file_scope
                .as_ref()
                .map(|scope| scope.untracked_write_prefixes.as_slice())
                .unwrap_or_default(),
        );

        let artifacts = wf_execution_shared::agent_prompt::build_exposure_artifacts(
            &env,
            settings.tool_call_protocol.as_ref(),
            if settings.available_is_unset {
                None
            } else {
                Some(settings.available_tool_names.as_slice())
            },
            &settings.initial_tool_names,
            &settings.discoverable_tool_names,
            &settings.hidden_tool_names,
            settings.enable_general_tool,
        );

        let mut coordinator = coordinator::build_coordinator(
            self.gateway.clone(),
            ctx,
            agent_config,
            self.agent_loop_registry.clone(),
        );
        let agent_loop_id =
            wf_types::Id::from(format!("{}:{}", ctx.node_id, wf_common::generate_id()));
        coordinator = coordinator.with_agent_loop_id(agent_loop_id.clone());

        // Record the node -> agent loop id mapping for later addressing.
        wf_execution_shared::context::record_agent_loop_binding(
            &ctx.variables,
            &ctx.node_id,
            &agent_loop_id.to_string(),
        );

        // Loop-boundary history normalization: upstream archives carry
        // upstream bucket shapes; rewrite once to this loop's target
        // exposure (including tools activated by prior TOOL_VISIBILITY
        // nodes) so the new schema and the replayed history agree. The
        // rewritten history is self-consistent (call/result ids remapped
        // together), so no id-map sidecar is needed downstream.
        let mut initial_conversation = conversation::normalize_conversation_for_target(
            conversation::collect_initial_conversation(ctx),
            &conversation::TargetExposure {
                registry: ctx.tool_registry.as_deref(),
                available: &settings.available_tool_names,
                available_is_unset: settings.available_is_unset,
                initial: &settings.initial_tool_names,
                discoverable: &settings.discoverable_tool_names,
                hidden: &settings.hidden_tool_names,
                enable_general_tool: settings.enable_general_tool,
                activated: &settings.activated_tool_names,
            },
        );

        // Blocked tools are owned by the coordinator merge (read from the
        // visibility store wired with the workflow variables): pushing a
        // separate notice here would be stripped by the coordinator
        // clear-then-write normalization and would land before the
        // volatile tail instead of after it. The merged entry notice keeps
        // the tail order history, volatile tail, merged notice, user task.
        let message = settings.input_text.clone();
        // Task-boundary adoption: the first node of this execution to
        // render this agent configuration freezes the effective
        // header; later nodes reuse it, so template changes landing
        // mid-workflow only apply after the execution stops. A
        // carried conversation whose header differs is decided by
        // the node boundary policy (snapshot/ask/auto).
        let (candidate_header, candidate_source, candidate_sections, candidate_provenance) =
            match &frozen_hit {
                Some(hit) => (
                    hit.header.clone(),
                    wf_execution_shared::agent_prompt::PromptCandidateSource::Present,
                    hit.sections.clone(),
                    hit.provenance.clone(),
                ),
                None => (
                    assembled.stable_header.clone(),
                    assembled.prompt_source,
                    assembled.section_fingerprints.clone(),
                    assembled.provenance.clone(),
                ),
            };
        let (
            effective_header,
            adoption,
            replaced_existing,
            effective_sections,
            effective_provenance,
        ) = prompt_adoption::resolve_header_adoption(
            ctx,
            &source_fingerprint,
            candidate_header,
            candidate_source,
            &candidate_sections,
            &candidate_provenance,
            &initial_conversation,
        )
        .await;
        assembled.stable_header = effective_header;
        assembled.section_fingerprints = effective_sections;
        assembled.provenance = effective_provenance;
        if replaced_existing {
            // The carried history was produced under the previous
            // header; compress it before the new header lands when
            // the host configuration enables pre-adopt compression.
            prompt_adoption::compress_if_adopted(
                ctx,
                &self.gateway,
                &settings.model,
                &mut initial_conversation,
            )
            .await;
        }
        wf_execution_shared::agent_prompt::apply_assembled_prompt_with_adoption(
            &mut initial_conversation,
            &assembled,
            adoption,
        );

        let loop_config = AgentLoopConfig {
            file_scope: ctx.file_scope.as_ref().map(|s| {
                wf_types::config::file_scope::ExecutionFileScope {
                    conflict_mode_overrides: None,
                    enabled: Some(s.enabled),
                    read_prefixes: Some(s.read_prefixes.clone()),
                    write_prefixes: Some(s.write_prefixes.clone()),
                    checkpoint_prefixes: Some(s.checkpoint_prefixes.clone()),
                    untracked_write_prefixes: Some(s.untracked_write_prefixes.clone()),
                    workdir: s.workdir.clone(),
                    checkpoint_ignore_patterns: if s.checkpoint_ignore_patterns.is_empty() {
                        None
                    } else {
                        Some(s.checkpoint_ignore_patterns.clone())
                    },
                    checkpoint_force_include_prefixes: if s
                        .checkpoint_force_include_prefixes
                        .is_empty()
                    {
                        None
                    } else {
                        Some(s.checkpoint_force_include_prefixes.clone())
                    },
                }
            }),
            agent_id: ctx.node_id.clone(),
            model: settings.model,
            generation: None,
            // Unset inherits all registered tools; an explicit list (even
            // empty for a pure chat run) is a closed whitelist.
            available_tool_names: if settings.available_is_unset {
                None
            } else {
                Some(settings.available_tool_names)
            },
            initial_tool_names: settings.initial_tool_names,
            discoverable_tool_names: settings.discoverable_tool_names,
            enable_general_tool: settings.enable_general_tool,
            activated_tool_names: settings.activated_tool_names,
            hidden_tool_names: settings.hidden_tool_names,
            hooks: settings.hooks,
            max_iterations: Some(settings.max_iterations),
            max_execution_time: settings.max_execution_time,
            tool_call_protocol: settings.tool_call_protocol,
            token_limit: settings.token_limit,
            token_warning_threshold: settings.token_warning_threshold,
            enable_token_tracking: settings.enable_token_tracking,
            checkpoint_message_interval: settings.checkpoint_message_interval,
            general_description: artifacts.general_description,
            discoverable_metadata_block: artifacts.discoverable_metadata_block,
            // Turn-level projection stays off here: the one-time boundary
            // normalization above covers the loop-entry shapes, and per-turn
            // rewrites would churn the KV-cache-friendly request prefix.
            history_normalization: false,
            context_schema: None,
            context_strict: None,
            temporary_mode: None,
            compaction_engine: None,
            compaction_engine_config: None,
            dynamic_context: assembled.volatile_context.clone(),
        };

        // Shared fail-fast gate with the direct agent entry: unknown names,
        // pool-external entries and contradictory buckets surface here
        // instead of failing piecemeal at first tool call. Without a tool
        // registry only the registry-free shape checks run, so blank
        // names, duplicates and pool-external entries still fail fast.
        if let Some(registry) = ctx.tool_registry.as_deref() {
            if let Err(errors) =
                wf_agent::validation::AgentLoopValidator::validate_or_fail(&loop_config, registry)
            {
                let detail = errors
                    .iter()
                    .map(|e| format!("{}: {}", e.field, e.message))
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(crate::error::WorkflowError::ConfigError {
                    node_id: ctx.node_id.to_string(),
                    field: errors
                        .first()
                        .map(|e| e.field.clone())
                        .unwrap_or_else(|| "agent_loop".to_string()),
                    detail,
                });
            }
        } else if let Err(errors) = wf_agent::validation::validate_or_fail_syntax(&loop_config) {
            let detail = errors
                .iter()
                .map(|e| format!("{}: {}", e.field, e.message))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(crate::error::WorkflowError::ConfigError {
                node_id: ctx.node_id.to_string(),
                field: errors
                    .first()
                    .map(|e| e.field.clone())
                    .unwrap_or_else(|| "agent_loop".to_string()),
                detail,
            });
        }

        let loop_input = AgentLoopInput {
            message,
            context: std::collections::HashMap::new(),
            conversation: initial_conversation,
            images: Vec::new(),
        };

        if settings.stream_enabled {
            let stream = coordinator.execute_stream(loop_config, loop_input).await;
            return stream::run_streaming(stream, ctx, agent_loop_id.clone()).await;
        }

        match coordinator.execute(loop_config, loop_input).await {
            Ok(output) => {
                // The completion tool carries the verdict: its `result`
                // is the delivery the next node must read, and its
                // `variables` are the workflow writes (for example the
                // handoff revision flag). The agent output alone only
                // holds the trailing assistant text, which is empty on a
                // clean tool finish, so the payload takes precedence here.
                // Variable writes go through the guarded entry, which
                // rejects engine-internal and read-only system names; a
                // rejected write warns without failing the node so one bad
                // key cannot sink an otherwise accepted delivery.
                let completion = conversation::extract_completion(&output.conversation);
                let effective_output = completion
                    .result
                    .map(Value::String)
                    .unwrap_or(output.result);
                for (name, value) in &completion.variables {
                    if let Err(e) = ctx.set_variable(name.clone(), value.clone()) {
                        tracing::warn!(
                            node_id = %ctx.node_id,
                            variable = %name,
                            error = %e,
                            "agent completion variable rejected, keeping previous value"
                        );
                    }
                }
                conversation::export_conversation(ctx, &output.conversation);
                // The export bumps the outer array versions, so the outer
                // arrays resume compression ownership here with a writer
                // emission (no settle; the next LLM reader settles).
                let exported: Vec<String> = ctx
                    .node_config
                    .as_ref()
                    .and_then(|c| c.get("message_outputs"))
                    .and_then(|v| v.as_array())
                    .map(|entries| {
                        entries
                            .iter()
                            .filter_map(|e| e.get("target_context_id"))
                            .filter_map(|v| v.as_str())
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                if !exported.is_empty() {
                    super::llm::token_budget::maybe_emit_writer_compaction(ctx, &exported).await;
                }

                let mut metadata = std::collections::HashMap::new();
                {
                    use wf_execution_shared::context::node_metadata as keys;
                    metadata.insert(
                        keys::ITERATION_COUNT.to_string(),
                        serde_json::Value::Number(output.iterations.into()),
                    );
                    metadata.insert(
                        keys::AGENT_LOOP_ID.to_string(),
                        serde_json::Value::String(agent_loop_id.to_string()),
                    );
                    metadata.insert(
                        keys::MESSAGE_COUNT.to_string(),
                        serde_json::Value::Number(serde_json::Number::from(
                            output.conversation.len() as u64,
                        )),
                    );
                }

                Ok(NodeExecutionResult {
                    output: effective_output,
                    next_node_ids: Vec::new(),
                    metadata,
                })
            }
            Err(e) => Err(crate::error_analysis::agent_failure_node_failure(
                &ctx.node_id,
                wf_agent::error_analysis::analyze_error(&e).error_type,
                e.to_string(),
            )),
        }
    }
}
