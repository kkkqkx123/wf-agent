use std::collections::HashMap;

use serde_json::Value;

use tokio::sync::RwLock;
use wf_execution_shared::conversation_session::ConversationSession;
use wf_execution_shared::types::execution_entity::ExecutionStatus;
use wf_tools::callback::{AgentLoopConfig, AgentLoopOutput};
use wf_types::agent_execution::TemporaryMode;
use wf_types::checkpoint::CheckpointTiming;

use super::settle::{settle_kind, SettleKind};
use super::AgentLoopCoordinator;
use crate::coordinator::execution::{AgentExecutionCoordinator, IterationPersist};
use crate::coordinator::iteration::{
    AgentIterationCoordinator, IterationMode, DEFAULT_TOKEN_WARNING_THRESHOLD,
};
use crate::coordinator::state_transitor::AgentLoopStateTransitor;
use crate::entity::AgentLoopEntity;
use crate::error::{AgentError, AgentResult};
use crate::hook::AgentHookEmitter;
use crate::persistence::build_agent_execution;
use crate::stream::AgentEventSink;

/// Per-iteration `AgentExecution` record persister backed by the shared
/// execution state manager.
pub(super) struct AgentRecordPersister {
    pub(super) state_manager: wf_execution_shared::execution_state::ExecutionStateManager,
}

#[async_trait::async_trait]
impl IterationPersist for AgentRecordPersister {
    async fn persist_iteration(&self, entity: &AgentLoopEntity) {
        let record = build_agent_execution(entity).await;
        self.state_manager.persist_agent(&record).await;
    }
}

impl AgentLoopCoordinator {
    /// Spawn the conversation compression consumer for the live session
    /// (self-consumption, compression chain closure): completed compression
    /// events matching the loop id are applied to the conversation with
    /// a version check, then snapshotted through a post-compression
    /// checkpoint. Returns the task handle, aborted on every exit path
    /// of the execution.
    pub(super) fn spawn_compression_consumer(
        &self,
        config: &AgentLoopConfig,
        entity: &std::sync::Arc<AgentLoopEntity>,
        conversation: std::sync::Arc<RwLock<ConversationSession>>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let agent_loop_id = entity.id().to_string();
        // Ephemeral read-only turns take no checkpoints at all, including
        // the post-compression snapshot: derive through the run config so
        // the ephemeral tier yields no integration here either.
        let checkpoint = self
            .checkpoint_integration_for_config(config)
            .map(
                |integration| crate::conversation_compression::CompressionCheckpoint {
                    entity: entity.clone(),
                    integration,
                },
            );
        let limits = wf_execution_shared::resolve_effective_compaction_limits(
            self.compaction_limits.clone(),
        );
        self.event_bus.as_ref().map(move |bus| {
            crate::conversation_compression::spawn_conversation_compression_consumer(
                bus.clone(),
                agent_loop_id,
                conversation,
                Some(entity.clone()),
                checkpoint,
                limits,
            )
        })
    }

    /// One lifecycle template shared by `execute`, `execute_stream` and
    /// `resume_from_checkpoint`: register + parent link, start record,
    /// BEFORE_USER_PROMPT, compression consumer, the execution body
    /// (`execute_inner`) and the end record. Streaming is only an
    /// iteration-level transport mode; the outer template is identical.
    pub(super) async fn run_loop(
        &self,
        config: &AgentLoopConfig,
        entity: std::sync::Arc<AgentLoopEntity>,
        prompt: String,
        mode: IterationMode,
        sink: Option<AgentEventSink>,
    ) -> AgentResult<AgentLoopOutput> {
        self.validate_checkpoint_config(config)?;
        // Persisted authorization wins on resume. Only a fresh run without
        // checkpoint state is initialized from the host approval options.
        {
            let mut state = entity.state.write().await;
            if state.authorization().grants.is_empty() {
                if let Some(ref options) = self.approval_options {
                    let grants = options.path_grants.clone().unwrap_or_default();
                    if !grants.is_empty() {
                        *state.authorization_mut() =
                            wf_types::tool::path_grant::AuthorizationState::from_grants(grants);
                    }
                }
            }
        }
        if let Some(ref registry) = self.entity_registry {
            if let Err(e) = registry.register(entity.clone()) {
                // Entity build derived this child onto the parent manager;
                // a rejected registration must not leave that reference
                // behind on a parent that never adopted the execution.
                if let Some(parent_id) = entity.parent_execution_id() {
                    if let Some(parent) = registry.get(&parent_id) {
                        parent.as_ref().hierarchy_manager().remove_child(
                            entity.id().as_str(),
                            &wf_types::execution::ExecutionType::Agent,
                        );
                    }
                }
                return Err(e);
            }
            // Parent association for agent-to-agent nesting: the manager
            // derive path already registered the child on the parent manager,
            // so only link when the manager has no record yet.
            if let Some(parent_id) = entity.parent_execution_id() {
                if let Some(parent) = registry.get(&parent_id) {
                    let already = parent
                        .hierarchy_manager()
                        .children()
                        .iter()
                        .any(|c| c.child_id == *entity.id());
                    if !already {
                        parent.register_child(entity.id().clone()).await;
                    }
                }
            }
        }
        // Phase-based persistence: a start record before the loop runs, then a
        // final record carrying the terminal status once it settles.
        self.persist_agent(&entity).await;

        // BEFORE_USER_PROMPT: the user-input boundary. The prompt is already
        // committed into the conversation; this fires before the loop start
        // event so observers see the input enter the loop. A
        // `create_checkpoint` opt-in settles one strategy-gated checkpoint
        // through the run-derived handle (same derivation as the execution
        // body, so the message backstop and explicit strategies both apply).
        let mut prompt_hook_data = HashMap::new();
        prompt_hook_data.insert("prompt".to_string(), Value::String(prompt));
        let prompt_checkpoint = self.checkpoint_integration_for_config(config);
        AgentHookEmitter::fire_agent_point_with_checkpoint(
            &entity,
            "BEFORE_USER_PROMPT",
            prompt_hook_data,
            self.hook_handler_registry.as_deref(),
            self.event_bus.as_deref(),
            prompt_checkpoint.as_ref(),
        )
        .await;

        // The conversation applies compression results itself (it subscribes
        // to COMPLETED events on the bus); the consumer is aborted once the
        // loop finishes.
        let consumer =
            self.spawn_compression_consumer(config, &entity, entity.conversation().clone());
        // Boxed for the same reason as the execution coordinator: the inner
        // body sets up the iteration coordinator and drives the first
        // checkpoints, so its future is large and must not be inlined here.
        let outcome = Box::pin(self.execute_inner(config, entity.clone(), mode, sink)).await;
        if let Some(handle) = consumer {
            handle.abort();
        }
        // Release the parent-stream observer so the forwarding task exits
        // with the loop instead of outliving it on the entity's sender.
        entity.clear_subagent_tx();
        self.persist_agent(&entity).await;
        outcome
    }

    /// Persist the current `AgentExecution` record from the entity state.
    pub(super) async fn persist_agent(&self, entity: &AgentLoopEntity) {
        let Some(manager) = self.state_manager.as_ref() else {
            return;
        };
        let record = build_agent_execution(entity).await;
        manager.persist_agent(&record).await;
    }

    pub(super) async fn execute_inner(
        &self,
        config: &AgentLoopConfig,
        entity: std::sync::Arc<AgentLoopEntity>,
        mode: IterationMode,
        sink: Option<AgentEventSink>,
    ) -> AgentResult<AgentLoopOutput> {
        AgentLoopStateTransitor::start_agent_loop(&entity, self.event_bus.as_deref()).await?;

        // BEFORE_AGENT fires once per run, right after the start event and
        // before the first iteration (symmetric with AFTER_AGENT). The hook
        // pipeline is event-only: failing conditions or template errors only
        // degrade to a skipped event, never to an engine error. A
        // `create_checkpoint` opt-in settles one strategy-gated checkpoint;
        // failures only warn.
        let mut start_hook_data = HashMap::new();
        start_hook_data.insert("model".to_string(), Value::String(config.model.clone()));
        start_hook_data.insert(
            "max_iterations".to_string(),
            Value::Number(serde_json::Number::from(
                config.max_iterations.unwrap_or(self.default_max_iterations),
            )),
        );
        let checkpoint = self.checkpoint_integration_for_config(config);
        // A second handle kept for the outcome checkpoints: the first one is
        // moved into the execution coordinator that drives the iteration
        // loop, and the terminal status only settles after it returns.
        let outcome_checkpoint = self.checkpoint_integration_for_config(config);
        AgentHookEmitter::fire_agent_point_with_checkpoint(
            &entity,
            "BEFORE_AGENT",
            start_hook_data,
            self.hook_handler_registry.as_deref(),
            self.event_bus.as_deref(),
            checkpoint.as_ref(),
        )
        .await;

        if let Some(ref cp) = checkpoint {
            cp.create_lifecycle_checkpoint(&entity, CheckpointTiming::Manual, None)
                .await;
        }

        let mut coordinator = AgentIterationCoordinator::new(
            self.gateway.clone(),
            self.tool_registry.clone(),
            self.metrics.clone(),
        )
        .with_approval(self.approval_options.clone(), self.approval_handler.clone())
        .with_visibility_store(self.visibility_store.clone())
        .with_token_warning_threshold(
            config
                .token_warning_threshold
                .unwrap_or(DEFAULT_TOKEN_WARNING_THRESHOLD),
        )
        .with_token_tracking_enabled(config.enable_token_tracking.unwrap_or(true))
        .with_general_description(config.general_description.clone())
        .with_discoverable_metadata_block(config.discoverable_metadata_block.clone())
        .with_hook_handler_registry(self.hook_handler_registry.clone())
        // Intra-iteration boundary checkpoints (tool calls, compression
        // signals, message-count backstop) share the run strategy.
        .with_checkpoint(self.checkpoint_integration_for_config(config))
        .with_message_interval(config.checkpoint_message_interval);
        if let Some(mut limits) = self.compaction_limits.clone() {
            // A resumed execution carries the engine snapshot in its config.
            // That snapshot wins over the host default so the instance keeps
            // the same engine across checkpoint restore (engine_id contract).
            if let Some(ref engine_name) = config.compaction_engine {
                limits.engine = Some(engine_name.clone());
            }
            if config.compaction_engine_config.is_some() {
                limits.engine_config = config.compaction_engine_config.clone();
            }
            let engine_name = limits
                .engine
                .clone()
                .unwrap_or_else(|| wf_execution_shared::BUILTIN_ENGINE_NAME.to_string());
            let engine_config = limits
                .engine_config
                .clone()
                .unwrap_or(serde_json::Value::Null);
            let engine = match wf_execution_shared::build_compaction_engine_with_config(
                &engine_name,
                engine_config,
            ) {
                Some(engine) => engine,
                None => {
                    // Q5: an unknown engine recorded in a checkpoint must not
                    // wedge recovery. At live assembly we still reject loudly.
                    if config.compaction_engine.is_some() {
                        tracing::warn!(
                            "checkpoint engine '{engine_name}' is unavailable; \
                             falling back to builtin for this execution"
                        );
                        wf_execution_shared::build_compaction_engine(
                            wf_execution_shared::BUILTIN_ENGINE_NAME,
                        )
                        .ok_or_else(|| {
                            crate::error::AgentError::Validation(
                                "builtin compaction engine unavailable".to_string(),
                            )
                        })?
                    } else {
                        return Err(crate::error::AgentError::Validation(format!(
                            "unknown compaction engine '{engine_name}' for execution; \
                             register a native engine factory or use 'builtin'"
                        )));
                    }
                }
            };
            entity.bind_compaction(engine.clone(), limits.clone());
            coordinator = coordinator
                .with_compaction_limits(limits)
                .with_compaction_engine(engine);
        }
        if let Some(timeout_ms) = self.settle_timeout_ms {
            coordinator = coordinator.with_settle_timeout_ms(timeout_ms);
        }
        // File-content observation: the agent actor partition receives
        // precise file-tool events and scoped shell diffs. Blocking,
        // streaming, retry and nested executions share this observer
        // contract through the tool context.
        if let Some(ref manager) = self.file_checkpoint_manager {
            let global = manager.default_scope().cloned();
            let workspace = manager
                .workspace_root()
                .map(|p| p.to_string_lossy().to_string());
            let resolved = wf_checkpoint::resolve_execution_scope_checked(
                global.as_ref(),
                None,
                None,
                config.file_scope.as_ref(),
                workspace.as_deref(),
            )
            .map_err(|e| {
                crate::error::AgentError::Validation(format!("invalid execution file scope: {e}"))
            })?;
            coordinator = coordinator.with_file_scope(Some(resolved.clone()));
            // Ephemeral read-only turns take no checkpoints, so they also
            // leave no file history: observing file diffs without a
            // snapshot to anchor them would only bloat the session.
            if resolved.enabled && config.temporary_mode != Some(TemporaryMode::Ephemeral) {
                let parent = entity.parent_execution_id().map(|id| id.to_string());
                let session = wf_checkpoint::CheckpointSession::new_with_scope(
                    manager.clone(),
                    &entity.id().to_string(),
                    parent.as_deref(),
                    Some(resolved),
                )?;
                coordinator = coordinator.with_checkpoint_session(Some(session));
            }
        } else if let Some(scope) = config.file_scope.as_ref() {
            let resolved =
                wf_checkpoint::resolve_execution_scope_checked(None, None, None, Some(scope), None)
                    .map_err(|e| {
                        crate::error::AgentError::Validation(format!(
                            "invalid execution file scope: {e}"
                        ))
                    })?;
            coordinator = coordinator.with_file_scope(Some(resolved));
        }
        if let Some(ref bus) = self.event_bus {
            coordinator = coordinator.with_event_bus(bus.clone());
        }
        // Streaming is an iteration-level transport mode: the same skeleton,
        // with deltas/lifecycle events forwarded through the sink.
        if mode == IterationMode::Streaming {
            if let Some(sink) = sink {
                coordinator = coordinator.with_streaming(sink);
                // Publish the observer on the entity so triggered children,
                // which resolve the parent through the registry instead of a
                // tool call, report their lifecycle into the same stream.
                if let Some(tx) = coordinator.subagent_tx() {
                    entity.set_subagent_tx(tx);
                }
            }
        }
        let iteration_coordinator = std::sync::Arc::new(coordinator);
        // The `general` tool resolves its invoker per execution from the
        // execution context; inject once for the whole run (the coordinator
        // is rebuilt per run, so no unregister step exists).
        iteration_coordinator.set_general_invoker(entity.clone());
        let mut execution_coordinator =
            AgentExecutionCoordinator::new(iteration_coordinator.clone())
                .with_checkpoint(checkpoint)
                .with_iteration_persist(self.state_manager.as_ref().map(|manager| {
                    std::sync::Arc::new(AgentRecordPersister {
                        state_manager: manager.clone(),
                    }) as std::sync::Arc<dyn IterationPersist>
                }))
                .with_metrics(self.metrics.clone());
        if let Some(ref bus) = self.signal_bus {
            execution_coordinator = execution_coordinator.with_signal_bus(bus.clone());
        }

        let profile_id = entity.model().to_string();
        if let Some(ref metrics) = self.metrics {
            metrics.agent().record_execution_start(&profile_id);
            metrics.agent_loop().record_execution_start();
        }

        let max_iterations = config.max_iterations.unwrap_or(self.default_max_iterations);
        if max_iterations > self.max_iterations_cap {
            return Err(AgentError::Validation(format!(
                "max_iterations ({max_iterations}) exceeds the configured hard limit ({})",
                self.max_iterations_cap
            )));
        }
        let start = wf_common::now();
        // The execution coordinator's future inlines the whole iteration
        // loop (including the checkpoint path), which is the single largest
        // consumer of this call stack. Boxing it keeps that state machine on
        // the heap so a nested run does not compound frames here.
        let outcome = Box::pin(execution_coordinator.execute(
            &entity,
            max_iterations,
            config.max_execution_time,
        ))
        .await;

        match outcome {
            Ok((result, iterations)) => {
                let duration_ms = (wf_common::now() - start) as f64;
                if result.completion_data.is_some() || !result.should_continue {
                    AgentLoopStateTransitor::complete_agent_loop(
                        &entity,
                        self.event_bus.as_deref(),
                    )
                    .await?;
                    // Snapshot the settled `Completed` status. The loop-end
                    // boundary inside the execution coordinator runs before
                    // the status settles, so this is the record that actually
                    // carries the completed state.
                    if let Some(ref cp) = outcome_checkpoint {
                        cp.create_lifecycle_checkpoint(&entity, CheckpointTiming::OnComplete, None)
                            .await;
                    }
                }
                if let Some(ref metrics) = self.metrics {
                    metrics
                        .agent()
                        .record_execution_complete(&profile_id, true, duration_ms);
                    metrics
                        .agent_loop()
                        .record_execution_complete(true, duration_ms);
                }
                let mut hook_data = HashMap::new();
                hook_data.insert(
                    "total_iterations".to_string(),
                    Value::Number(iterations.into()),
                );
                hook_data.insert("success".to_string(), Value::Bool(true));
                hook_data.insert(
                    "finish_reason".to_string(),
                    Value::String(result.finish_reason.as_str().to_string()),
                );
                AgentHookEmitter::fire_agent_point_with_checkpoint(
                    &entity,
                    "AFTER_AGENT",
                    hook_data,
                    self.hook_handler_registry.as_deref(),
                    self.event_bus.as_deref(),
                    outcome_checkpoint.as_ref(),
                )
                .await;

                let conversation = entity.conversation().read().await.messages().to_vec();
                if let Some(root) = self
                    .file_checkpoint_manager
                    .as_ref()
                    .and_then(|manager| manager.workspace_root())
                {
                    if let Some(coordinator) =
                        wf_checkpoint::WorkspaceCoordinator::lookup_for_path(root)
                    {
                        coordinator.clear_execution(&entity.id().to_string());
                    }
                }
                Ok(AgentLoopOutput {
                    agent_loop_id: entity.id().clone(),
                    result: result.content,
                    iterations,
                    finish_reason: result.finish_reason,
                    conversation,
                    completion: result.completion_data,
                })
            }
            Err(e) => {
                let duration_ms = (wf_common::now() - start) as f64;
                // Settle the terminal state. An explicit stop already reached
                // a terminal state through the entity's `stop()`; a wall-clock
                // or pause timeout lands on `Timeout`; an active host shutdown
                // cancels instead of failing; everything else fails.
                // A settle failure is logged, never propagated: replacing the
                // run error with a state-transition error would hide the root
                // cause from every downstream consumer.
                let status = entity.state.read().await.status();
                if !status.is_terminal() {
                    let shutdown = wf_common::shutdown::is_active_shutdown();
                    let settle = match settle_kind(&e, shutdown) {
                        SettleKind::Timeout => {
                            AgentLoopStateTransitor::timeout_agent_loop(
                                &entity,
                                self.event_bus.as_deref(),
                            )
                            .await
                        }
                        SettleKind::Cancel => {
                            // Cancellation only changes the classification. The
                            // original error stays on the state for audit.
                            AgentLoopStateTransitor::cancel_agent_loop_with_error(
                                &entity,
                                e.to_string(),
                                self.event_bus.as_deref(),
                            )
                            .await
                        }
                        SettleKind::Fail => {
                            AgentLoopStateTransitor::fail_agent_loop(
                                &entity,
                                e.to_string(),
                                self.event_bus.as_deref(),
                            )
                            .await
                        }
                    };
                    if let Err(settle_err) = settle {
                        tracing::error!(
                            "failed to settle terminal state after run error '{e}': {settle_err}"
                        );
                    }
                }
                // Snapshot the settled terminal status with a trigger that
                // says how the run ended, so cancelled, timed-out, stopped
                // and failed runs stay distinguishable instead of all reading
                // as an in-flight error checkpoint.
                if let Some(ref cp) = outcome_checkpoint {
                    let settled = entity.state.read().await.status();
                    let trigger = match settled {
                        ExecutionStatus::Timeout => CheckpointTiming::OnTimeout,
                        ExecutionStatus::Cancelled => CheckpointTiming::OnCancel,
                        ExecutionStatus::Stopped => CheckpointTiming::OnStopped,
                        ExecutionStatus::Failed => CheckpointTiming::OnFailure,
                        _ => CheckpointTiming::OnError,
                    };
                    cp.create_lifecycle_checkpoint(&entity, trigger, None).await;
                }
                if let Some(ref metrics) = self.metrics {
                    metrics
                        .agent()
                        .record_execution_complete(&profile_id, false, duration_ms);
                    metrics
                        .agent_loop()
                        .record_execution_complete(false, duration_ms);
                    metrics.agent_loop().record_error("agent_loop");
                }
                // AFTER_AGENT fires on the failure path too (success=false +
                // error summary), keeping the lifecycle observation symmetric.
                // A `create_checkpoint` opt-in settles through the outcome
                // handle; failures only warn.
                let mut hook_data = HashMap::new();
                hook_data.insert("success".to_string(), Value::Bool(false));
                hook_data.insert("error".to_string(), Value::String(e.to_string()));
                AgentHookEmitter::fire_agent_point_with_checkpoint(
                    &entity,
                    "AFTER_AGENT",
                    hook_data,
                    self.hook_handler_registry.as_deref(),
                    self.event_bus.as_deref(),
                    outcome_checkpoint.as_ref(),
                )
                .await;
                if let Some(root) = self
                    .file_checkpoint_manager
                    .as_ref()
                    .and_then(|manager| manager.workspace_root())
                {
                    if let Some(coordinator) =
                        wf_checkpoint::WorkspaceCoordinator::lookup_for_path(root)
                    {
                        coordinator.clear_execution(&entity.id().to_string());
                    }
                }
                Err(e)
            }
        }
    }

    /// Reconstruct the runtime state of a checkpointed agent loop from
    /// storage (via the shared checkpoint integration) as a resume source.
    ///
    /// Both resume modes funnel through here, so this is where the resume
    /// contract is enforced: only a snapshot of a live run may be continued.
    /// A recorded terminal status means the run already settled, and
    /// re-driving it belongs to an explicit new execution rather than to
    /// `resume`, so the restore is rejected instead of silently restarted.
    /// Read-only restore and preview go through `restore_entity` directly and
    /// keep working for any snapshot, terminal included.
    pub(super) async fn restore_checkpoint(
        &self,
        checkpoint_id: &str,
    ) -> AgentResult<crate::checkpoint::coordinator::RestoredAgentLoop> {
        let restore = self
            .build_checkpoint_integration_any()
            .restore_entity(checkpoint_id)
            .await?;
        let status = &restore.state.status;
        if status.is_terminal() {
            return Err(AgentError::IllegalStateTransition(format!(
                "checkpoint {checkpoint_id} records terminal status {status:?}: \
                 resume only continues a live run, start a new execution to re-drive it"
            )));
        }
        Ok(restore)
    }
}
