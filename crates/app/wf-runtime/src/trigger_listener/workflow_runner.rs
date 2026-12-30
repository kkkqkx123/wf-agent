//! User trigger template registry and the sub-workflow runners that execute
//! triggered actions (`TriggerAction::ExecuteTriggeredSubworkflow`).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};
use wf_core::internal_signal::InternalSignalBus;
use wf_core::registry::Registry;
use wf_core::EventBus;
use wf_execution_shared::context::ExecutorContext;
use wf_execution_shared::ContextCompressionRequestedMeta;
use wf_llm::LlmGateway;
use wf_resource::registry::ResourceRegistries;
use wf_types::events::BaseEvent;
use wf_types::node::StaticNodeType;
use wf_types::trigger::{TriggerAction, TriggerTemplate};
use wf_types::workflow::WorkflowTemplate;
use wf_types::workflow_execution::{
    WorkflowEdge, WorkflowExecutionOptions, WorkflowGraphStructure, WorkflowNode,
};
use wf_types::TriggerExecutionOutcome;
use wf_workflow::error::{WorkflowError, WorkflowResult};
use wf_workflow::handler::NodeHandler;
use wf_workflow::trigger::{
    SubworkflowRunOutput, SubworkflowRunner, TriggerActionRunner, TriggerTemplateRegistry,
};
use wf_workflow::{WorkflowCoordinator, WorkflowExecutionEntity};

use super::ledger::{record_trigger_execution, TriggerOutcome};
use super::write_back::{handle_subworkflow_output, CompressionWriteBackError};
use super::{ExecutionContextRegistry, TriggerLedger, DEFAULT_TRIGGER_TIMEOUT_MS};

/// Trigger template registry backed by the wf-resource registrar.
///
/// With an execution-context registry attached, events carrying a live
/// execution id see that execution's frozen trigger pins: each pinned
/// template is substituted with the snapshot instance warmed at graph
/// resolution, so a pinned execution keeps matching the condition and
/// action it started with even after the live template moves on.
/// Execution-less events always see the live set.
pub struct ResourceTriggerRegistry {
    registries: Arc<ResourceRegistries>,
    contexts: Option<Arc<ExecutionContextRegistry>>,
}

impl ResourceTriggerRegistry {
    pub fn new(registries: Arc<ResourceRegistries>) -> Self {
        Self {
            registries,
            contexts: None,
        }
    }

    /// Attach the shared execution-context registry that holds per-
    /// execution trigger pins and the warmed snapshot cache.
    pub fn with_contexts(mut self, contexts: Arc<ExecutionContextRegistry>) -> Self {
        self.contexts = Some(contexts);
        self
    }
}

impl TriggerTemplateRegistry for ResourceTriggerRegistry {
    fn templates(&self, event: &BaseEvent) -> Vec<TriggerTemplate> {
        let mut templates: Vec<TriggerTemplate> = self
            .registries
            .trigger_templates()
            .list()
            .iter()
            .filter_map(|key| {
                self.registries
                    .trigger_templates()
                    .get(key)
                    .map(|template| template.as_ref().clone())
            })
            .collect();
        let (Some(contexts), Some(execution_id)) = (&self.contexts, &event.execution_id) else {
            return templates;
        };
        for pin in contexts.trigger_pins_for(execution_id.as_str()) {
            match contexts.cached_trigger_template(&pin.template_id, &pin.version) {
                Some(pinned) => {
                    let position = templates
                        .iter()
                        .position(|t| t.source_id.as_deref() == Some(pin.template_id.as_str()))
                        .or_else(|| templates.iter().position(|t| t.name == pinned.name));
                    match position {
                        Some(index) => templates[index] = pinned,
                        None => templates.push(pinned),
                    }
                }
                None => {
                    // The pin froze a version graph resolution failed to
                    // warm (or the cache lost it): fail closed for this
                    // template only, never fall back to the live one.
                    tracing::error!(
                        execution_id = %execution_id,
                        template_id = %pin.template_id,
                        version = %pin.version,
                        "pinned trigger template instance unavailable; skipping template for this execution"
                    );
                    templates.retain(|t| t.source_id.as_deref() != Some(pin.template_id.as_str()));
                }
            }
        }
        templates
    }
}

/// Convert a workflow template into an executable graph structure.
///
/// The predefined templates are flat (no subgraph expansion): nodes map
/// directly, the first node is the start (START_FROM_MESSAGE) and the last
/// node the end (CONTINUE_FROM_MESSAGE) of the summary workflow.
pub fn template_to_graph(template: &WorkflowTemplate) -> WorkflowGraphStructure {
    let nodes: Vec<WorkflowNode> = template
        .definition
        .nodes
        .iter()
        .map(|node| WorkflowNode {
            id: node.id.clone(),
            name: node.name.clone(),
            node_type: serde_json::to_string(&node.node_type)
                .map(|s| s.trim_matches('"').to_string())
                .unwrap_or_default(),
            inner: node.config.clone().unwrap_or(Value::Null),
        })
        .collect();
    let edges: Vec<WorkflowEdge> = template
        .definition
        .edges
        .iter()
        .map(|edge| WorkflowEdge {
            id: edge.id.clone(),
            source_node_id: edge.source_node_id.clone(),
            target_node_id: edge.target_node_id.clone(),
            r#type: edge.r#type.clone(),
            condition: edge.condition.clone(),
            label: edge.label.clone(),
            description: edge.description.clone(),
            error_route: None,
        })
        .collect();
    WorkflowGraphStructure {
        start_node_id: nodes.first().map(|node| node.id.clone()),
        end_node_ids: nodes
            .last()
            .map(|node| vec![node.id.clone()])
            .unwrap_or_default(),
        nodes,
        edges,
        error_default: None,
    }
}

/// Sub-workflow runner over the workflow coordinator.
pub struct WorkflowRunner {
    registries: Arc<ResourceRegistries>,
    event_bus: Arc<EventBus>,
    handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
    /// Write-back registry of live workflow executions: every execution
    /// registers its variable map at start and unregisters at end.
    contexts: Arc<ExecutionContextRegistry>,
    /// Optional skill loader injected into builtin tool executors.
    skill_loader: Option<Arc<wf_tools::SkillLoader>>,
    /// Shared tool registry (builtin handlers + skills + MCP tools). When
    /// absent, a fresh registry is created per run.
    tool_registry: Option<Arc<wf_tools::registry::ToolRegistry>>,
    /// Typed signal bus for internal workflow/agent signals.
    signal_bus: Option<Arc<InternalSignalBus>>,
    /// Resolved resource limits (workflow caps and execution defaults)
    /// applied to every sub-workflow this runner starts. `None` keeps the
    /// engine's built-in defaults.
    limits: Option<wf_types::config::limits::LimitsConfig>,
}

impl WorkflowRunner {
    pub fn new(
        registries: Arc<ResourceRegistries>,
        event_bus: Arc<EventBus>,
        gateway: Arc<LlmGateway>,
        contexts: Arc<ExecutionContextRegistry>,
    ) -> Self {
        Self::with_skill_loader(registries, event_bus, gateway, contexts, None, None)
    }

    pub fn with_skill_loader(
        registries: Arc<ResourceRegistries>,
        event_bus: Arc<EventBus>,
        gateway: Arc<LlmGateway>,
        contexts: Arc<ExecutionContextRegistry>,
        skill_loader: Option<Arc<wf_tools::SkillLoader>>,
        agent_loop_registry: Option<Arc<wf_agent::registry::AgentLoopRegistry>>,
    ) -> Self {
        Self {
            registries,
            event_bus,
            handlers: wf_workflow::create_default_handlers_with(
                gateway,
                None,
                None,
                agent_loop_registry,
            ),
            contexts,
            skill_loader,
            tool_registry: None,
            signal_bus: None,
            limits: None,
        }
    }

    /// Inject the typed signal bus: control signals from trigger actions
    /// reach the executed sub-workflow's coordinator through it.
    pub fn with_signal_bus(mut self, bus: Arc<InternalSignalBus>) -> Self {
        self.signal_bus = Some(bus);
        self
    }

    /// Inject resolved resource limits: workflow iteration caps, navigation
    /// multiplier and execution defaults (node timeout / max execution
    /// time) applied to every sub-workflow started here.
    pub fn with_limits(mut self, limits: wf_types::config::limits::LimitsConfig) -> Self {
        self.limits = Some(limits);
        self
    }

    /// Like [`WorkflowRunner::with_skill_loader`], but uses a caller-provided
    /// shared tool registry (skills and MCP tools pre-wired) for every run.
    pub fn with_tool_registry(
        registries: Arc<ResourceRegistries>,
        event_bus: Arc<EventBus>,
        gateway: Arc<LlmGateway>,
        contexts: Arc<ExecutionContextRegistry>,
        tool_registry: Option<Arc<wf_tools::registry::ToolRegistry>>,
        sandbox: Option<Arc<wf_sandbox::SandboxRuntime>>,
        agent_loop_registry: Option<Arc<wf_agent::registry::AgentLoopRegistry>>,
    ) -> Self {
        Self {
            registries,
            event_bus,
            handlers: wf_workflow::create_default_handlers_with(
                gateway,
                sandbox,
                None,
                agent_loop_registry,
            ),
            contexts,
            skill_loader: None,
            tool_registry,
            signal_bus: None,
            limits: None,
        }
    }
}

#[async_trait]
impl SubworkflowRunner for WorkflowRunner {
    async fn run(&self, workflow_id: &str, input: Value) -> WorkflowResult<SubworkflowRunOutput> {
        let template = self
            .registries
            .workflows()
            .get(workflow_id)
            .ok_or_else(|| {
                WorkflowError::TriggerError(format!(
                    "Triggered workflow '{}' not found in resource registries",
                    workflow_id
                ))
            })?
            .as_ref()
            .clone();
        let graph = template_to_graph(&template);

        let max_execution_time = template
            .definition
            .triggered_subworkflow_config
            .as_ref()
            .and_then(|config| config.timeout)
            // Template-level timeout wins; fall back to the configured
            // execution default (0 = unlimited, matching the engine).
            .or_else(|| {
                self.limits
                    .as_ref()
                    .and_then(|l| l.execution_defaults.as_ref())
                    .and_then(|d| d.max_execution_time_ms)
            });
        // Checkpoints follow the template's `triggered_subworkflow_config`:
        // a triggered sub-workflow may opt into checkpoint
        // capture; the pre-refactor default (false) stays when unconfigured.
        let enable_checkpoints = template
            .definition
            .triggered_subworkflow_config
            .as_ref()
            .and_then(|config| config.enable_checkpoints)
            .unwrap_or(false);
        let limits = self.limits.clone().unwrap_or_default();
        let compression_depth = input.get("compressionDepth").and_then(|v| v.as_u64());
        let options = WorkflowExecutionOptions {
            policy_pause: None,
            file_scope: None,
            input: Some(input),
            max_steps: None,
            timeout: None,
            max_execution_time,
            enable_checkpoints: Some(enable_checkpoints),
            node_timeout: limits
                .execution_defaults
                .as_ref()
                .and_then(|d| d.node_timeout_ms),
            max_pause_duration: None,
            max_navigation_multiplier: limits
                .workflow
                .as_ref()
                .and_then(|w| w.max_navigation_multiplier),
            loop_max_iterations_cap: limits
                .workflow
                .as_ref()
                .and_then(|w| w.loop_max_iterations_cap),
            cycle_max_revisits_per_node: limits
                .workflow
                .as_ref()
                .and_then(|w| w.cycle_max_revisits_per_node),
        };

        let tool_registry = match &self.tool_registry {
            Some(shared) => shared.clone(),
            None => {
                let fresh = Arc::new(wf_tools::create_default_tool_registry());
                if let Some(loader) = &self.skill_loader {
                    fresh.set_skill_loader(loader.clone());
                }
                fresh
            }
        };

        let exec_ctx = ExecutorContext::new(
            wf_common::generate_id(),
            wf_common::generate_id(),
            Some(self.event_bus.clone()),
            tool_registry,
            options,
        )
        .with_resource_registries(self.registries.clone());
        // Compression nesting marker: the compression service tags its input
        // with the next depth so summary runs never emit their own chain.
        // Absent for ordinary triggered runs (depth zero, no suppression).
        if let Some(depth) = compression_depth {
            wf_workflow::message_context::set_compression_depth(&exec_ctx.variables, depth);
        }
        let exec_ctx = match &self.signal_bus {
            Some(bus) => exec_ctx.with_signal_bus(bus.clone()),
            None => exec_ctx,
        };
        // Lifecycle wiring (compression chain closure): the execution's
        // variable map is the write-back target of its named message arrays;
        // registered at start and unregistered at end, so the trigger
        // listener can write compressed arrays back even while the execution
        // continues (or after it finished, harmlessly).
        let execution_id = exec_ctx.execution_id.clone();
        self.contexts
            .register_workflow(execution_id.clone(), exec_ctx.variables.clone());
        let entity = WorkflowExecutionEntity::new(
            exec_ctx.execution_id.clone(),
            exec_ctx.workflow_id.clone(),
        );
        let mut coordinator =
            WorkflowCoordinator::new(exec_ctx, graph, self.handlers.clone())?.with_entity(entity);
        let outcome = coordinator.execute().await;
        self.contexts.unregister(&execution_id);
        outcome.map(|output| SubworkflowRunOutput {
            execution_id: execution_id.clone(),
            output,
        })
    }
}

/// The user-template sub-workflow action: the concrete
/// [`TriggerActionRunner`] for `TriggerAction::ExecuteTriggeredSubworkflow`.
///
/// Runs the configured summary sub-workflow over the live message array the
/// triggering event names (anchored on its emission version, since the audit
/// event carries no snapshot), writes the compressed array back into the
/// emitting execution's named context (workflow targets through the
/// [`ExecutionContextRegistry`]) and publishes `CONTEXT_COMPRESSION_COMPLETED`.
///
/// The engine-internal compression chain is served by the trigger-side
/// compression pipeline (handed over from the `CompressionService` hook
/// adapter) instead; this runner exists for user
/// trigger templates. Other action types are executed synchronously by the
/// message node handlers (wf-workflow), not by the event listener.
#[derive(Clone)]
pub struct SubworkflowActionRunner {
    bus: Arc<EventBus>,
    runner: Arc<dyn SubworkflowRunner>,
    contexts: Arc<ExecutionContextRegistry>,
    /// Listener shutdown token; fire-and-forget sub-workflows race against
    /// it so in-flight runs are stopped at shutdown.
    shutdown: CancellationToken,
    /// Optional durable ledger: every triggered sub-workflow run is recorded
    /// for the management surface, and the trigger-state registry inside the
    /// ledger records the fired trigger and its in-flight status for
    /// checkpoint capture.
    ledger: Option<Arc<TriggerLedger>>,
}

impl SubworkflowActionRunner {
    pub fn new(
        bus: Arc<EventBus>,
        runner: Arc<dyn SubworkflowRunner>,
        contexts: Arc<ExecutionContextRegistry>,
        shutdown: CancellationToken,
    ) -> Self {
        Self::with_ledger(bus, runner, contexts, shutdown, None)
    }

    pub fn with_ledger(
        bus: Arc<EventBus>,
        runner: Arc<dyn SubworkflowRunner>,
        contexts: Arc<ExecutionContextRegistry>,
        shutdown: CancellationToken,
        ledger: Option<Arc<TriggerLedger>>,
    ) -> Self {
        Self {
            bus,
            runner,
            contexts,
            shutdown,
            ledger,
        }
    }

    /// The checkpoint trigger-state registry, when the ledger carries one.
    fn trigger_states(&self) -> Option<Arc<wf_workflow::TriggerStateRegistry>> {
        self.ledger
            .as_ref()
            .and_then(|ledger| ledger.trigger_state_registry.clone())
    }
}

#[async_trait]
impl TriggerActionRunner for SubworkflowActionRunner {
    async fn run(&self, template: &TriggerTemplate, event: &BaseEvent) -> WorkflowResult<()> {
        let Some(action) = &template.action else {
            return Ok(());
        };
        let TriggerAction::ExecuteTriggeredSubworkflow {
            triggered_workflow_id,
            wait_for_completion,
            timeout,
            ..
        } = action
        else {
            // Other action types are executed synchronously by the trigger
            // node handlers, not by the event listener.
            return Ok(());
        };

        // The event must name a message array of a live workflow execution.
        // The audit event carries no snapshot: the runner reads the emitting
        // execution's live array and anchors on the emission version — a
        // version match means no append landed since emission, so the live
        // array is exactly the emission-time snapshot. Anything else is
        // skipped (best-effort compression). The typed parse validates the
        // event type and the required keys, so a schema drift surfaces as a
        // logged skip instead of a silent empty-array degradation.
        let meta = match ContextCompressionRequestedMeta::try_from(event) {
            Ok(meta) => meta,
            Err(e) => {
                debug!(
                    "Trigger '{}' matched but the event is not a valid compression request: {}",
                    template.name, e
                );
                return Ok(());
            }
        };
        let Some(execution_id) = event.execution_id.clone() else {
            return Ok(());
        };
        let target_context_id = meta.target_context_id;
        // Versioned write-back: the compressed array is written back only if
        // the target array is still at the version the emission was checked
        // against; concurrent appends discard stale results.
        let expected_version = meta.array_version;
        let token_limit = meta.token_limit;
        let Some(variables) = self.contexts.variables_for(&execution_id) else {
            debug!(
                "Trigger '{}' matched but execution '{}' exposes no live message array (agent \
                 conversations are served by the compression hook), skipping",
                template.name, execution_id
            );
            return Ok(());
        };
        if wf_workflow::message_context::array_version(&variables, &target_context_id)
            != expected_version
        {
            debug!(
                "Trigger '{}' matched but the array for execution '{}' '{}' moved past version {}, \
                 skipping",
                template.name, execution_id, target_context_id, expected_version
            );
            return Ok(());
        }
        let messages = wf_workflow::message_context::get_context(&variables, &target_context_id);
        if messages.is_empty() {
            debug!(
                "Trigger '{}' matched but the named message array is empty, skipping",
                template.name
            );
            return Ok(());
        }

        let input = serde_json::json!({ "conversationHistory": messages });
        let wait = wait_for_completion.unwrap_or(true);
        let timeout_ms = timeout.unwrap_or(DEFAULT_TRIGGER_TIMEOUT_MS);

        // Trigger runtime state (checkpoint audit): the trigger fired for the
        // emitting execution and its run is now in flight.
        if let Some(registry) = self.trigger_states() {
            registry.record_start(
                &execution_id,
                wf_workflow::TriggerStateRecord::running(
                    template.name.clone(),
                    event.id.to_string(),
                    event.r#type.as_str().to_string(),
                    wf_common::now(),
                ),
            );
        }

        let start = wf_common::now();
        let result = if wait {
            // The synchronous wait races listener shutdown exactly like the
            // fire-and-forget branch, and keeps the abandonment typed as an
            // interruption instead of surfacing a generic trigger error.
            let result = tokio::select! {
                _ = self.shutdown.cancelled() => Err(WorkflowError::SharedError(
                    wf_execution_shared::error::ExecutionSharedError::InterruptionError {
                        kind: wf_execution_shared::error::InterruptionKind::Stop,
                        detail: format!(
                            "Triggered subworkflow '{}' abandoned at listener shutdown",
                            triggered_workflow_id
                        ),
                    },
                )),
                elapsed = tokio::time::timeout(
                    std::time::Duration::from_millis(timeout_ms),
                    self.run_subworkflow(
                        triggered_workflow_id,
                        input,
                        event,
                        &target_context_id,
                        expected_version,
                        token_limit,
                    ),
                ) => match elapsed {
                    Ok(result) => result,
                    Err(_) => Err(WorkflowError::ExecutionTimeout(format!(
                        "Triggered subworkflow '{}' timed out after {}ms",
                        triggered_workflow_id, timeout_ms
                    ))),
                },
            };
            // One ledger reading of the wait outcome: the shutdown-arm
            // interruption is an abandonment, not an execution failure.
            let child_execution_id = result
                .as_ref()
                .ok()
                .map(|child_id| wf_types::Id::from(child_id.clone()));
            let outcome = match &result {
                Ok(_) => TriggerExecutionOutcome::Completed,
                Err(WorkflowError::SharedError(
                    wf_execution_shared::error::ExecutionSharedError::InterruptionError { .. },
                )) => TriggerExecutionOutcome::Abandoned,
                Err(_) => TriggerExecutionOutcome::Failed,
            };
            if let Some(registry) = self.trigger_states() {
                registry.record_end(&execution_id, &event.id.to_string(), outcome.as_str());
            }
            record_trigger_execution(
                &self.ledger,
                template,
                event,
                TriggerOutcome {
                    action_type: "execute_triggered_subworkflow",
                    outcome,
                    error: result.as_ref().err().map(|e| e.to_string()),
                    execution_time_ms: wf_common::now() - start,
                    child_execution_id,
                },
            )
            .await;
            result.map(|_| ())
        } else {
            // Fire-and-forget: the emitting execution must not wait. The
            // ledger entry is written by the spawned task with the real
            // outcome (abandonment at shutdown included), never at
            // submission time.
            let runner = self.runner.clone();
            let contexts = self.contexts.clone();
            let bus = self.bus.clone();
            let shutdown = self.shutdown.clone();
            let ledger = self.ledger.clone();
            let parent_execution_id = execution_id.clone();
            let event_id = event.id.to_string();
            let workflow_id = triggered_workflow_id.clone();
            let template = template.clone();
            let event = event.clone();
            let target_context_id = target_context_id.clone();
            let action_type = "execute_triggered_subworkflow";

            let callback = async move {
                // Shared single-attempt path with the builtin plan batch:
                // timeout wording, empty-output handling and shutdown
                // semantics come from one helper (`max_retries = 0` keeps
                // the user-template single-summary shape).
                let (_attempts, single) = super::compression::run_single_with_retry(
                    &runner,
                    &workflow_id,
                    input,
                    timeout_ms,
                    0,
                    &shutdown,
                )
                .await;
                let (outcome, error, child_execution_id) = match single {
                    Ok((messages, child_id)) => match serde_json::to_value(&messages) {
                        Ok(output) => match handle_subworkflow_output(
                            &contexts,
                            &bus,
                            &super::write_back::CompressionWriteBack {
                                execution_id: event.execution_id.as_deref().unwrap_or_default(),
                                agent_loop_id: event.agent_loop_id.as_deref(),
                                target_context_id: &target_context_id,
                                expected_version,
                                tail_keep: wf_execution_shared::DEFAULT_COMPRESSION_TAIL_KEEP,
                                token_limit,
                                degraded: false,
                                degraded_dropped: 0,
                                run_id: None,
                                block_outcomes: &[],
                                estimator: super::write_back::estimator_for_target(
                                    &contexts,
                                    event.execution_id.as_deref().unwrap_or_default(),
                                    &target_context_id,
                                ),
                            },
                            &output,
                        )
                        .await
                        {
                            Ok(()) => (
                                TriggerExecutionOutcome::Completed,
                                None,
                                Some(wf_types::Id::from(child_id)),
                            ),
                            Err(CompressionWriteBackError::Expired(detail)) => {
                                warn!(
                                        "Triggered subworkflow '{}' write-back expired (stale version): {}",
                                        workflow_id, detail
                                    );
                                (
                                    TriggerExecutionOutcome::Abandoned,
                                    Some(detail),
                                    Some(wf_types::Id::from(child_id)),
                                )
                            }
                            Err(CompressionWriteBackError::Failed(error)) => {
                                let detail = error.to_string();
                                warn!(
                                        "Triggered subworkflow '{}' completed but write-back failed: {}",
                                        workflow_id, detail
                                    );
                                (
                                    TriggerExecutionOutcome::Failed,
                                    Some(detail),
                                    Some(wf_types::Id::from(child_id)),
                                )
                            }
                        },
                        Err(e) => {
                            warn!("Triggered subworkflow '{workflow_id}' output not serializable: {e}");
                            (
                                TriggerExecutionOutcome::Failed,
                                Some(e.to_string()),
                                Some(wf_types::Id::from(child_id)),
                            )
                        }
                    },
                    Err(super::compression::SingleRunError::Aborted) => {
                        debug!(
                            "Triggered subworkflow '{}' aborted at shutdown",
                            workflow_id
                        );
                        (
                            TriggerExecutionOutcome::Abandoned,
                            Some("aborted at listener shutdown".to_string()),
                            None,
                        )
                    }
                    Err(super::compression::SingleRunError::Failed(error)) => {
                        warn!("Triggered subworkflow '{}' failed: {}", workflow_id, error);
                        (TriggerExecutionOutcome::Failed, Some(error), None)
                    }
                };
                if let Some(registry) = ledger
                    .as_ref()
                    .and_then(|l| l.trigger_state_registry.clone())
                {
                    registry.record_end(&parent_execution_id, &event_id, outcome.as_str());
                }
                record_trigger_execution(
                    &ledger,
                    &template,
                    &event,
                    TriggerOutcome {
                        action_type,
                        outcome,
                        error,
                        execution_time_ms: wf_common::now() - start,
                        child_execution_id,
                    },
                )
                .await;
            };

            tokio::spawn(callback);
            Ok(())
        };
        result
    }
}

impl SubworkflowActionRunner {
    /// Run the sub-workflow, write the compressed array back to the named
    /// context of the emitting execution and emit the completed event.
    async fn run_subworkflow(
        &self,
        workflow_id: &str,
        input: serde_json::Value,
        event: &BaseEvent,
        target_context_id: &str,
        expected_version: u64,
        token_limit: u64,
    ) -> WorkflowResult<String> {
        let run_output = self.runner.run(workflow_id, input).await?;
        let output = run_output.output.clone();
        let child_execution_id = run_output.execution_id.clone();
        handle_subworkflow_output(
            &self.contexts,
            &self.bus,
            &super::write_back::CompressionWriteBack {
                execution_id: event.execution_id.as_deref().unwrap_or_default(),
                agent_loop_id: event.agent_loop_id.as_deref(),
                target_context_id,
                expected_version,
                tail_keep: wf_execution_shared::DEFAULT_COMPRESSION_TAIL_KEEP,
                token_limit,
                degraded: false,
                degraded_dropped: 0,
                run_id: None,
                block_outcomes: &[],
                estimator: super::write_back::estimator_for_target(
                    &self.contexts,
                    event.execution_id.as_deref().unwrap_or_default(),
                    target_context_id,
                ),
            },
            &output,
        )
        .await
        .map_err(WorkflowError::from)?;
        Ok(child_execution_id)
    }
}
