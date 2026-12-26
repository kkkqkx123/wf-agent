use std::sync::Arc;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use wf_execution_shared::hooks::HookContext;
use wf_execution_shared::hooks::HookHandlerRegistry;
use wf_execution_shared::middleware::tool::{apply_arguments, apply_result};
use wf_execution_shared::middleware::{MiddlewareChain, MiddlewarePurpose};
use wf_execution_shared::types::execution_entity::ExecutionEntity;
use wf_metrics::MetricsRegistry;
use wf_tools::registry::ToolRegistry;
use wf_types::message::{LlmToolCall, Message};
use wf_types::tool::approval::ToolApprovalOptions;

use crate::approval::RejectionMessageBuilder;
use crate::entity::AgentLoopEntity;
use crate::error::{AgentError, AgentResult};
use crate::hook::AgentHookEmitter;

mod approval;
mod general;
mod runner;
#[cfg(test)]
mod test;
mod types;

use approval::ToolApprovalGate;
use runner::{build_hook_data, failure_message, rejection_message, run_tool, workdir_of};
use types::{ApprovalOutcome, TaskOutcome, ToolRunCtx};

// Facade re-exports: `coordinator::tool` stays the single public path for
// tool-execution types consumed by sibling modules and external crates.
pub use general::GeneralToolContext;
pub(crate) use runner::is_scope_violation_message;
pub use types::{
    ToolCheckpointHandler, ToolExecutionMode, ToolProgressEvent, ToolProgressStatus,
    ToolVisibilityStore,
};

pub struct ToolExecutionCoordinator {
    tool_registry: Arc<ToolRegistry>,
    event_bus: Option<Arc<wf_core::EventBus>>,
    /// Shared hook receiver registry; hook points dispatch through it.
    hook_handler_registry: Option<Arc<HookHandlerRegistry>>,
    /// Plugin middleware chain: arguments are shaped before approval, results
    /// after execution. Shares the run's chain with the LLM points.
    middleware: MiddlewareChain,
    mode: ToolExecutionMode,
    metrics: Option<Arc<MetricsRegistry>>,
    approval: ToolApprovalGate,
    rejection_builder: RejectionMessageBuilder,
    progress_tx: Option<tokio::sync::mpsc::Sender<ToolProgressEvent>>,
    cancellation: Option<CancellationToken>,
    cancel_on_failure: bool,
    visibility_store: Option<Arc<dyn ToolVisibilityStore>>,
    checkpoint_handler: Option<Arc<dyn types::ToolCheckpointHandler>>,
    failure_protection: Option<Arc<wf_tools::failure_protection::ToolFailureProtectionState>>,
    /// Per-run `general` tool invoker. Injected once when the run starts
    /// (set after the coordinator is assembled); carried into every
    /// execution context snapshot so the builtin `general` handler resolves
    /// its invoker from the context instead of global per-execution state.
    general_invoker: Arc<std::sync::Mutex<Option<Arc<dyn wf_tools::general::GeneralToolInvoker>>>>,
    retry_budget: Option<Arc<wf_common::retry::RetryBudget>>,
    /// File-content observer (agent actor partition). Independent from the
    /// execution-state `checkpoint_handler` above.
    checkpoint_session: Option<wf_checkpoint::CheckpointSession>,
    /// Resolved execution filesystem scope gating tool paths.
    file_scope: wf_types::config::file_scope::ResolvedExecutionScope,
    /// Parent-stream observer for sub-agent lifecycle events, installed by
    /// the streaming iteration driver. Carried into every per-tool parent
    /// link so dispatched children report start/finish to the parent
    /// stream. `None` in blocking runs.
    subagent_tx: Option<tokio::sync::mpsc::Sender<wf_types::events::ExecutionStreamEvent>>,
    /// Strategy-gated checkpoint handle for hook `create_checkpoint` opt-ins
    /// (`BEFORE_TOOL_CALL` / `AFTER_TOOL_CALL`). Shared (Arc) so coordinator
    /// rebuilds stay cheap; `None` keeps hook fires checkpoint-free.
    agent_checkpoint: Option<Arc<crate::checkpoint::AgentCheckpointIntegration>>,
}

impl ToolExecutionCoordinator {
    pub fn new(tool_registry: Arc<ToolRegistry>) -> Self {
        Self {
            tool_registry,
            event_bus: None,
            hook_handler_registry: None,
            middleware: MiddlewareChain::installed(),
            mode: ToolExecutionMode::default(),
            metrics: None,
            approval: ToolApprovalGate::new(None, None),
            rejection_builder: RejectionMessageBuilder::new(),
            progress_tx: None,
            cancellation: None,
            cancel_on_failure: false,
            visibility_store: None,
            checkpoint_handler: None,
            failure_protection: None,
            general_invoker: Arc::new(std::sync::Mutex::new(None)),
            retry_budget: None,
            checkpoint_session: None,
            file_scope: wf_types::config::file_scope::ResolvedExecutionScope::none(),
            agent_checkpoint: None,
            subagent_tx: None,
        }
    }

    /// Attach the event bus tool-call hook events are published to.
    pub fn with_event_bus(mut self, event_bus: Option<Arc<wf_core::EventBus>>) -> Self {
        self.event_bus = event_bus;
        self
    }

    /// Inject the shared hook receiver registry; tool-call hooks dispatch
    /// through it (synchronous receiver notification + audit event).
    pub fn with_hook_handler_registry(
        mut self,
        registry: Option<Arc<HookHandlerRegistry>>,
    ) -> Self {
        self.hook_handler_registry = registry;
        self
    }

    /// Inject the plugin middleware chain for the tool points. Rebuilds of
    /// this coordinator must carry it forward, like the approval wiring.
    pub fn with_middleware(mut self, chain: MiddlewareChain) -> Self {
        self.middleware = chain;
        self
    }

    /// The chain this coordinator holds, so a rebuild preserves it.
    pub fn middleware_config(&self) -> MiddlewareChain {
        self.middleware.clone()
    }

    pub fn with_mode(mut self, mode: ToolExecutionMode) -> Self {
        self.mode = mode;
        self
    }

    pub fn with_metrics(mut self, metrics: Option<Arc<MetricsRegistry>>) -> Self {
        self.metrics = metrics;
        self
    }

    /// Stream tool progress events (started / completed / failed / cancelled)
    /// into the given channel. Default: no progress reporting.
    pub fn with_progress_tx(
        mut self,
        progress_tx: Option<tokio::sync::mpsc::Sender<ToolProgressEvent>>,
    ) -> Self {
        self.progress_tx = progress_tx;
        self
    }

    /// Merge an external cancellation token with the entity abort signal. All
    /// tool executions observe it; parallel mode additionally aborts the whole
    /// batch on cancellation.
    pub fn with_cancellation(mut self, cancellation: Option<CancellationToken>) -> Self {
        self.cancellation = cancellation;
        self
    }

    /// In parallel mode, abort the whole batch when any tool call fails.
    /// Default: `false` (independent tool execution, matching current
    /// behavior).
    pub fn with_cancel_on_failure(mut self, enabled: bool) -> Self {
        self.cancel_on_failure = enabled;
        self
    }

    /// Gate tool visibility before execution. Invisible tools produce an
    /// error message instead of executing. Default: all tools visible.
    pub fn with_visibility_store(mut self, store: Option<Arc<dyn ToolVisibilityStore>>) -> Self {
        self.visibility_store = store;
        self
    }

    /// Enable execution-state snapshot creation around tools whose metadata
    /// opts in via `create_checkpoint`. Default: no checkpoints. This is
    /// unrelated to file-content checkpoints (see `with_file_observer`):
    /// it snapshots the execution record, never file bytes.
    pub fn with_checkpoint_handler(
        mut self,
        handler: Option<Arc<dyn types::ToolCheckpointHandler>>,
    ) -> Self {
        self.checkpoint_handler = handler;
        self
    }

    /// Inject the file-content observer (agent actor partition). Kept as an
    /// independent capability so callers cannot mistake execution-state
    /// snapshots for file-content checkpoints.
    pub fn with_checkpoint_session(
        mut self,
        session: Option<wf_checkpoint::CheckpointSession>,
    ) -> Self {
        self.checkpoint_session = session;
        self
    }

    /// Inject the resolved execution filesystem scope.
    pub fn with_file_scope(
        mut self,
        scope: Option<wf_types::config::file_scope::ResolvedFileScope>,
    ) -> Self {
        self.file_scope = wf_types::config::file_scope::ResolvedExecutionScope { inner: scope };
        self
    }

    /// Current filesystem scope wiring.
    pub fn file_scope_config(&self) -> Option<wf_types::config::file_scope::ResolvedFileScope> {
        self.file_scope.inner.clone()
    }

    /// Enable failure protection: tools are blocked after a configurable
    /// number of consecutive failures, and successes reset the counter.
    /// Default: disabled.
    pub fn with_failure_protection(
        mut self,
        state: Option<Arc<wf_tools::failure_protection::ToolFailureProtectionState>>,
    ) -> Self {
        self.failure_protection = state;
        self
    }

    /// Enforce a shared retry budget on tool failure retries: each failed
    /// attempt consumes the budget; when exhausted retries are abandoned and
    /// the failure reason is returned. Default: no budget (fail on first
    /// error, matching the historical single-attempt behavior).
    pub fn with_retry_budget(mut self, budget: Option<Arc<wf_common::retry::RetryBudget>>) -> Self {
        self.retry_budget = budget;
        self
    }

    /// Inject the run's `general` tool invoker (once per run, before
    /// execution starts). The invoker is carried into every execution
    /// context snapshot built afterwards.
    pub fn set_general_invoker(&self, invoker: Arc<dyn wf_tools::general::GeneralToolInvoker>) {
        *wf_common::lock::lock_ok(self.general_invoker.lock()) = Some(invoker);
    }

    /// Register tool approval configuration. Without a handler and without
    /// explicit options every tool call is auto-approved by default.
    pub fn with_approval(
        mut self,
        options: Option<ToolApprovalOptions>,
        handler: Option<Arc<dyn crate::approval::ToolApprovalHandler>>,
    ) -> Self {
        self.approval = ToolApprovalGate::new(options, handler);
        self
    }

    /// Current approval wiring (options + handler); lets callers rebuild
    /// the coordinator without silently dropping the approval contract.
    pub fn approval_config(
        &self,
    ) -> (
        Option<ToolApprovalOptions>,
        Option<Arc<dyn crate::approval::ToolApprovalHandler>>,
    ) {
        self.approval.config()
    }

    /// Current file observer wiring; lets coordinator rebuilds preserve the
    /// file-content observation contract.
    pub fn checkpoint_session_config(&self) -> Option<wf_checkpoint::CheckpointSession> {
        self.checkpoint_session.clone()
    }

    /// Attach the strategy-gated checkpoint handle used for hook
    /// `create_checkpoint` opt-ins on the tool-call hook points. Shared via
    /// `Arc` so coordinator rebuilds stay cheap.
    pub fn with_agent_checkpoint(
        mut self,
        checkpoint: Option<Arc<crate::checkpoint::AgentCheckpointIntegration>>,
    ) -> Self {
        self.agent_checkpoint = checkpoint;
        self
    }

    /// Current hook-checkpoint wiring; lets coordinator rebuilds preserve
    /// the hook opt-in contract.
    pub fn agent_checkpoint_config(
        &self,
    ) -> Option<Arc<crate::checkpoint::AgentCheckpointIntegration>> {
        self.agent_checkpoint.clone()
    }

    /// Attach the hook-checkpoint handle on an already assembled
    /// coordinator (used by the iteration coordinator after `with_checkpoint`).
    pub fn set_agent_checkpoint(
        &mut self,
        checkpoint: Option<Arc<crate::checkpoint::AgentCheckpointIntegration>>,
    ) {
        self.agent_checkpoint = checkpoint;
    }

    pub fn with_rejection_builder(mut self, builder: RejectionMessageBuilder) -> Self {
        self.rejection_builder = builder;
        self
    }

    /// Install the parent-stream observer for sub-agent lifecycle events.
    /// Set once per streaming run by the iteration driver; dispatched
    /// children report start/finish through it. `None` keeps dispatched
    /// children silent (blocking runs).
    pub fn with_subagent_tx(
        mut self,
        tx: Option<tokio::sync::mpsc::Sender<wf_types::events::ExecutionStreamEvent>>,
    ) -> Self {
        self.subagent_tx = tx;
        self
    }

    /// Current sub-agent observer wiring; lets coordinator rebuilds
    /// preserve the streaming parent-link contract.
    pub fn subagent_tx_config(
        &self,
    ) -> Option<tokio::sync::mpsc::Sender<wf_types::events::ExecutionStreamEvent>> {
        self.subagent_tx.clone()
    }

    pub fn tool_registry(&self) -> &Arc<ToolRegistry> {
        &self.tool_registry
    }

    /// The runtime visibility gate used for execution and per-turn assembly.
    pub fn visibility_store(&self) -> Option<Arc<dyn ToolVisibilityStore>> {
        self.visibility_store.clone()
    }

    /// Snapshot the immutable execution context shared by sequential and
    /// parallel tool runs.
    fn run_ctx(&self) -> ToolRunCtx {
        let (approval_options, approval_handler) = self.approval.config();
        ToolRunCtx {
            registry: self.tool_registry.clone(),
            metrics: self.metrics.clone(),
            progress_tx: self.progress_tx.clone(),
            approval_options,
            approval_handler,
            checkpoint_handler: self.checkpoint_handler.clone(),
            failure_protection: self.failure_protection.clone(),
            visibility_store: self.visibility_store.clone(),
            general_invoker: wf_common::lock::lock_ok(self.general_invoker.lock()).clone(),
            retry_budget: self.retry_budget.clone(),
            checkpoint_session: self.checkpoint_session.clone(),
            file_scope: self.file_scope.clone(),
            parent_link: None,
            cancellation: None,
            owning_parent_execution_id: None,
        }
    }

    /// Resolve the current exposure for an entity through the same single
    /// decision source the schema assembly consumes.
    async fn current_exposure(&self, entity: &AgentLoopEntity) -> wf_tools::ExposureResolution {
        let activated_tools = {
            let state = entity.state.read().await;
            state.tool_discovery().activated_tools.clone()
        };
        let skill_cap = wf_tools::skill_tool_cap(&entity.id().to_string());
        wf_tools::resolve_tool_exposure(wf_tools::ExposureInput {
            registry: self.tool_registry.as_ref(),
            available: entity.available_pool(),
            initial_names: entity.initial_tool_names(),
            discoverable_names: entity.discoverable_tool_names(),
            hidden_names: entity.hidden_tool_names(),
            enable_general_tool: entity.enable_general_tool(),
            activated_tools: &activated_tools,
            exposure_overrides: &entity.exposure_overrides().iter().cloned().collect(),
            tool_cap: skill_cap.as_ref(),
        })
    }

    /// Direct-call exposure gate for one tool name. Returns the rejection
    /// reason when a direct invocation is not allowed in the current
    /// resolution (`None` means the direct call may proceed to approval).
    async fn direct_gate_rejection(
        &self,
        entity: &AgentLoopEntity,
        tool_name: &str,
    ) -> Option<String> {
        let resolution = self.current_exposure(entity).await;
        wf_tools::check_direct_tool_callable(&resolution, tool_name).err()
    }

    /// The immutable execution context, exposed for the `general` tool
    /// invoker so inner invocations share the exact same pipeline.
    pub(crate) fn execution_ctx(&self) -> ToolRunCtx {
        self.run_ctx()
    }

    pub async fn execute_tool_calls(
        &self,
        entity: &AgentLoopEntity,
        tool_calls: &[LlmToolCall],
    ) -> AgentResult<Vec<Message>> {
        match self.mode {
            ToolExecutionMode::Sequential => self.execute_sequential(entity, tool_calls).await,
            ToolExecutionMode::Parallel => self.execute_parallel(entity, tool_calls).await,
        }
    }

    /// Plugin argument shaping, applied once per call before any gate that
    /// inspects the arguments.
    ///
    /// It must run before approval, not after: the approval prompt (human or
    /// policy) has to review the arguments that will actually execute, and
    /// the hook gate has to veto the same values. Returns the calls unchanged
    /// (no clone) when no plugin is wired.
    async fn shape_tool_arguments(&self, tool_calls: &[LlmToolCall]) -> Vec<LlmToolCall> {
        if self.middleware.is_empty() {
            return Vec::new();
        }
        let mut shaped = Vec::with_capacity(tool_calls.len());
        for tc in tool_calls {
            let (arguments, applied) = apply_arguments(
                &self.middleware,
                MiddlewarePurpose::AgentIteration,
                0,
                &tc.function.name,
                &tc.id,
                &tc.function.arguments,
            )
            .await;
            let mut tc = tc.clone();
            if applied {
                tc.function.arguments = arguments;
            }
            shaped.push(tc);
        }
        shaped
    }

    /// Apply argument shaping in place, falling back to the caller's slice
    /// when nothing was rewritten.
    async fn shaped_or_original(&self, tool_calls: &[LlmToolCall]) -> Vec<LlmToolCall> {
        let shaped = self.shape_tool_arguments(tool_calls).await;
        if shaped.is_empty() {
            tool_calls.to_vec()
        } else {
            shaped
        }
    }

    /// Plugin result shaping: text only, failure stays failure.
    async fn shape_tool_result(&self, tc: &LlmToolCall, message: Message, ok: bool) -> Message {
        let wf_types::message::MessageContentValue::Text(text) = &message.content else {
            return message;
        };
        let (shaped, applied) = apply_result(
            &self.middleware,
            MiddlewarePurpose::AgentIteration,
            0,
            &tc.function.name,
            ok,
            text,
        )
        .await;
        if !applied {
            return message;
        }
        let mut message = message;
        message.content = wf_types::message::MessageContentValue::Text(shaped);
        message
    }

    pub(crate) fn build_rejection_message(&self, tc: &LlmToolCall, reason: &str) -> Message {
        rejection_message(&self.rejection_builder, tc, reason)
    }

    /// Apply approval-edited parameters to a tool call copy.
    fn apply_edited_parameters(tc: &LlmToolCall, edited_parameters: &Option<Value>) -> LlmToolCall {
        let mut tc = tc.clone();
        if let Some(edited) = edited_parameters {
            tc.function.arguments = serde_json::to_string(edited).unwrap_or(tc.function.arguments);
        }
        tc
    }

    /// Approval gate for the streaming tool path: exposure gate first,
    /// then approval through the same batch pipeline as the sequential
    /// executor. Returns the effective call (approval-edited parameters
    /// applied) on approval, or the boxed rejection message plus its reason
    /// on denial. Approval rejections never fire tool hooks, matching the
    /// sequential path.
    pub async fn approve_single_for_stream(
        &self,
        entity: &AgentLoopEntity,
        tc: &LlmToolCall,
    ) -> Result<LlmToolCall, Box<(Message, String)>> {
        // Argument shaping precedes the exposure gate and approval, exactly
        // like the batch path; the returned call carries the shaped
        // arguments into execution.
        let shaped = self.shaped_or_original(std::slice::from_ref(tc)).await;
        let tc = &shaped[0];
        if let Some(reason) = self.direct_gate_rejection(entity, &tc.function.name).await {
            return Err(Box::new((
                self.build_rejection_message(tc, &reason),
                reason,
            )));
        }
        let outcomes = self
            .approval
            .approve_tool_calls(entity, std::slice::from_ref(tc), &self.tool_registry)
            .await;
        match outcomes.first() {
            Some(ApprovalOutcome::Rejected { reason }) => Err(Box::new((
                self.build_rejection_message(tc, reason),
                reason.clone(),
            ))),
            Some(ApprovalOutcome::Execute { edited_parameters }) => {
                Ok(Self::apply_edited_parameters(tc, edited_parameters))
            }
            None => Ok(tc.clone()),
        }
    }

    /// Direct-call exposure rejections for a batch, in order (`None` means
    /// the direct call may proceed to approval).
    async fn direct_gate_rejections(
        &self,
        entity: &AgentLoopEntity,
        tool_calls: &[LlmToolCall],
    ) -> Vec<Option<String>> {
        let mut rejections = Vec::with_capacity(tool_calls.len());
        for tc in tool_calls {
            rejections.push(self.direct_gate_rejection(entity, &tc.function.name).await);
        }
        rejections
    }

    async fn execute_sequential(
        &self,
        entity: &AgentLoopEntity,
        tool_calls: &[LlmToolCall],
    ) -> AgentResult<Vec<Message>> {
        // Plugin argument shaping precedes every gate below, so approval and
        // the BEFORE hook both see the arguments that will execute.
        let shaped = self.shaped_or_original(tool_calls).await;
        let tool_calls = shaped.as_slice();
        // Exposure gate first: hidden/gated/discoverable-direct calls are
        // rejected without consuming approval interactions; the remaining
        // calls go through the approval batch.
        let gate_rejections = self.direct_gate_rejections(entity, tool_calls).await;
        let allowed: Vec<LlmToolCall> = tool_calls
            .iter()
            .enumerate()
            .filter(|(idx, _)| gate_rejections[*idx].is_none())
            .map(|(_, tc)| tc.clone())
            .collect();
        let allowed_outcomes = self
            .approval
            .approve_tool_calls(entity, &allowed, &self.tool_registry)
            .await;
        let mut allowed_iter = allowed_outcomes.into_iter();
        let mut messages = Vec::with_capacity(tool_calls.len());

        for (idx, tc) in tool_calls.iter().enumerate() {
            if let Some(reason) = &gate_rejections[idx] {
                messages.push(self.build_rejection_message(tc, reason));
                continue;
            }
            // The approval handler must return exactly one outcome per
            // allowed call; a short list is a handler bug, surfaced as an
            // error instead of a panic on the hot path.
            let Some(outcome) = allowed_iter.next() else {
                return Err(AgentError::Internal(format!(
                    "approval returned fewer outcomes than the {} allowed tool calls",
                    allowed.len()
                )));
            };
            match outcome {
                ApprovalOutcome::Rejected { reason } => {
                    // The call never executes, so it has no tool lifecycle:
                    // no BEFORE/AFTER hook fires (the parallel path never
                    // fired them here either). The denial is observable
                    // through the rejection message itself.
                    messages.push(self.build_rejection_message(tc, &reason));
                    continue;
                }
                ApprovalOutcome::Execute { edited_parameters } => {
                    let tc = Self::apply_edited_parameters(tc, &edited_parameters);
                    // BEFORE_TOOL_CALL is a gate point: a veto denies the
                    // call exactly like an approval rejection (same
                    // rejection message, same error-carrying AFTER fire).
                    // The `_with_checkpoint` fire additionally settles a
                    // strategy-gated checkpoint on `create_checkpoint`
                    // opt-in; it only warns, so the veto decision is untouched.
                    let before = AgentHookEmitter::fire_agent_point_with_checkpoint(
                        entity,
                        "BEFORE_TOOL_CALL",
                        build_hook_data(&tc),
                        self.hook_handler_registry.as_deref(),
                        self.event_bus.as_deref(),
                        self.agent_checkpoint.as_deref(),
                    )
                    .await;
                    if let Some(reason) = before.gate_rejection_detail() {
                        let msg = self.build_rejection_message(&tc, &reason);
                        let mut hook_data = build_hook_data(&tc);
                        hook_data.insert("error".to_string(), Value::String(reason.clone()));
                        hook_data.insert(
                            "rejection_source".to_string(),
                            Value::String("hook_veto".to_string()),
                        );
                        AgentHookEmitter::fire_agent_point_with_checkpoint(
                            entity,
                            "AFTER_TOOL_CALL",
                            hook_data,
                            self.hook_handler_registry.as_deref(),
                            self.event_bus.as_deref(),
                            self.agent_checkpoint.as_deref(),
                        )
                        .await;
                        messages.push(msg);
                        continue;
                    }

                    let msg = self.execute_single_tool(entity, &tc).await?;

                    AgentHookEmitter::fire_agent_point_with_checkpoint(
                        entity,
                        "AFTER_TOOL_CALL",
                        build_hook_data(&tc),
                        self.hook_handler_registry.as_deref(),
                        self.event_bus.as_deref(),
                        self.agent_checkpoint.as_deref(),
                    )
                    .await;

                    messages.push(compact_background_message(&tc.function.name, msg));
                }
            }
        }

        Ok(messages)
    }

    async fn execute_parallel(
        &self,
        entity: &AgentLoopEntity,
        tool_calls: &[LlmToolCall],
    ) -> AgentResult<Vec<Message>> {
        // Same insertion point as the sequential path.
        let shaped = self.shaped_or_original(tool_calls).await;
        let tool_calls = shaped.as_slice();
        let gate_rejections = self.direct_gate_rejections(entity, tool_calls).await;
        let allowed: Vec<LlmToolCall> = tool_calls
            .iter()
            .enumerate()
            .filter(|(idx, _)| gate_rejections[*idx].is_none())
            .map(|(_, tc)| tc.clone())
            .collect();
        let allowed_outcomes = self
            .approval
            .approve_tool_calls(entity, &allowed, &self.tool_registry)
            .await;
        let mut allowed_iter = allowed_outcomes.into_iter();
        let mut messages: Vec<Option<Message>> = vec![None; tool_calls.len()];
        let mut run_ctx = self.run_ctx();
        run_ctx.cancellation = Some(self.batch_cancellation(entity));
        run_ctx.owning_parent_execution_id =
            entity.parent_execution_id().map(|id| id.to_string());
        run_ctx.parent_link = Some(wf_tools::callback::ParentLink {
            file_scope: self.file_scope.clone(),
            execution_id: entity.id().clone(),
            manager: entity.hierarchy_manager(),
            cancellation: run_ctx.cancellation.clone(),
            // The batch link carries the observer; each task stamps its
            // own tool call id after cloning (see the spawn below).
            tool_call_id: None,
            subagent_tx: self.subagent_tx.clone(),
        });
        let batch_cancellation = self.batch_cancellation(entity);

        // Batch vocabulary anchor: parallel tasks build their hook contexts
        // without the entity, so snapshot the loop status and iteration once
        // here. Spawned tasks reuse the same base keys as the sequential
        // path instead of a bare tool-only map.
        let (batch_status, batch_iteration) = {
            let state = entity.state.read().await;
            (format!("{:?}", state.status()), state.current_iteration())
        };

        let mut executed_any = false;
        let mut set = tokio::task::JoinSet::new();
        for (idx, tc) in tool_calls.iter().enumerate() {
            if let Some(reason) = &gate_rejections[idx] {
                messages[idx] = Some(self.build_rejection_message(tc, reason));
                continue;
            }
            // The approval handler must return exactly one outcome per
            // allowed call; a short list is a handler bug, surfaced as an
            // error instead of a panic on the hot path.
            let Some(outcome) = allowed_iter.next() else {
                return Err(AgentError::Internal(format!(
                    "approval returned fewer outcomes than the {} allowed tool calls",
                    allowed.len()
                )));
            };
            match &outcome {
                ApprovalOutcome::Rejected { reason } => {
                    messages[idx] = Some(self.build_rejection_message(tc, reason));
                }
                ApprovalOutcome::Execute { edited_parameters } => {
                    executed_any = true;
                    let tool_call = Self::apply_edited_parameters(tc, edited_parameters);
                    let mut run_ctx = run_ctx.clone();
                    // Stamp the task's own tool call id so a dispatched
                    // child correlates with its host card.
                    if let Some(ref mut link) = run_ctx.parent_link {
                        link.tool_call_id = Some(tool_call.id.clone());
                    }
                    let event_bus = self.event_bus.clone();
                    let hook_handler_registry = self.hook_handler_registry.clone();
                    let rejection_builder = self.rejection_builder.clone();
                    let entity_state = entity.state.clone();
                    let entity_hooks = entity.hooks().to_vec();
                    let entity_id = entity.id().clone();
                    let hook_cancellation = entity.get_abort_signal();
                    let task_cancellation = batch_cancellation.child_token();
                    let batch_status = batch_status.clone();

                    set.spawn(async move {
                        let hook_data = build_hook_data(&tool_call);
                        let before_ctx = HookContext::agent_base(
                            entity_id.clone(),
                            "BEFORE_TOOL_CALL".to_string(),
                            batch_status.clone(),
                            batch_iteration,
                            hook_data.clone(),
                            hook_cancellation.clone(),
                        );

                        let before = AgentHookEmitter::fire_point(
                            &entity_hooks,
                            "BEFORE_TOOL_CALL",
                            &before_ctx,
                            hook_handler_registry.as_deref(),
                            event_bus.as_deref(),
                        )
                        .await;
                        // Fired definition ids travel back with the task
                        // outcome so the batch-level checkpoint below honors
                        // only opt-ins that passed evaluation in some task.
                        let mut fired_hook_ids = before.matched_hook_ids.clone();

                        // BEFORE_TOOL_CALL is a gate point: a veto denies
                        // the call without running it. The denial surfaces
                        // as a rejection message identical to the sequential
                        // path (error-carrying AFTER fire included), and
                        // never counts as an execution failure for
                        // cancel_on_failure.
                        if let Some(reason) = before.gate_rejection_detail() {
                            let mut hook_data = hook_data;
                            hook_data.insert("error".to_string(), Value::String(reason.clone()));
                            let after_ctx = HookContext::agent_base(
                                entity_id.clone(),
                                "AFTER_TOOL_CALL".to_string(),
                                batch_status.clone(),
                                batch_iteration,
                                hook_data,
                                hook_cancellation.clone(),
                            );
                            let after = AgentHookEmitter::fire_point(
                                &entity_hooks,
                                "AFTER_TOOL_CALL",
                                &after_ctx,
                                hook_handler_registry.as_deref(),
                                event_bus.as_deref(),
                            )
                            .await;
                            fired_hook_ids.extend(after.matched_hook_ids);
                            return (
                                idx,
                                TaskOutcome::Rejected(rejection_message(
                                    &rejection_builder,
                                    &tool_call,
                                    &reason,
                                )),
                                fired_hook_ids,
                            );
                        }

                        let result = tokio::select! {
                            res = run_tool(
                                &run_ctx,
                                &tool_call,
                                &entity_id,
                                &entity_state,
                            ) => res,
                            _ = task_cancellation.cancelled() => Err(
                                wf_tools::tool_failure::ToolFailure::new(
                                    wf_tools::tool_failure::ToolFailureCode::Cancelled,
                                    "tool execution was cancelled before it finished",
                                )
                                .with_tool(tool_call.function.name.clone())
                                .with_hint("Re-issue the call if the operation is still needed."),
                            ),
                        };

                        let after_ctx = HookContext::agent_base(
                            entity_id.clone(),
                            "AFTER_TOOL_CALL".to_string(),
                            batch_status,
                            batch_iteration,
                            hook_data,
                            hook_cancellation,
                        );
                        let after = AgentHookEmitter::fire_point(
                            &entity_hooks,
                            "AFTER_TOOL_CALL",
                            &after_ctx,
                            hook_handler_registry.as_deref(),
                            event_bus.as_deref(),
                        )
                        .await;
                        fired_hook_ids.extend(after.matched_hook_ids);

                        match result {
                            Ok(msg) => (idx, TaskOutcome::Ok(msg), fired_hook_ids),
                            Err(reason) => (idx, TaskOutcome::Failed(reason), fired_hook_ids),
                        }
                    });
                }
            }
        }

        let mut aborted = false;
        // Union of fired definition ids across tasks: the batch-level
        // checkpoint honors an opt-in when it passed evaluation in any task.
        let mut fired_hook_ids: Vec<String> = Vec::new();
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok((idx, outcome, fired)) => {
                    for id in fired {
                        if !fired_hook_ids.contains(&id) {
                            fired_hook_ids.push(id);
                        }
                    }
                    match outcome {
                        TaskOutcome::Ok(msg) => {
                            messages[idx] =
                                Some(self.shape_tool_result(&tool_calls[idx], msg, true).await);
                        }
                        TaskOutcome::Rejected(msg) => {
                            messages[idx] =
                                Some(self.shape_tool_result(&tool_calls[idx], msg, false).await);
                        }
                        TaskOutcome::Failed(failure) => {
                            let msg = failure_message(
                                &failure,
                                Some(&tool_calls[idx].id),
                                Some(&tool_calls[idx].function.name),
                                workdir_of(&self.file_scope),
                            );
                            messages[idx] =
                                Some(self.shape_tool_result(&tool_calls[idx], msg, false).await);
                            if self.cancel_on_failure {
                                set.abort_all();
                                aborted = true;
                            }
                        }
                    }
                }
                Err(e) if e.is_cancelled() => {
                    // Task aborted as part of a batch cancellation.
                    aborted = true;
                }
                Err(e) => {
                    // Task panicked. Its slot is filled with a generic error
                    // below; the concrete panic is logged.
                    tracing::error!(error = %e, "parallel tool task panicked");
                    aborted = true;
                }
            }
        }

        // Fill slots for tasks that were aborted / panicked before producing a
        // result. Rejected tools already filled their slots above.
        if aborted {
            for (idx, slot) in messages.iter_mut().enumerate() {
                if slot.is_none() {
                    let tc = &tool_calls[idx];
                    let failure = wf_tools::tool_failure::ToolFailure::new(
                        wf_tools::tool_failure::ToolFailureCode::Cancelled,
                        "tool execution did not complete: the batch was aborted, cancelled or its task panicked",
                    )
                    .with_tool(tc.function.name.clone())
                    .with_hint("Re-issue the call if the operation is still needed.");
                    *slot = Some(failure_message(
                        &failure,
                        Some(&tc.id),
                        Some(&tc.function.name),
                        workdir_of(&self.file_scope),
                    ));
                }
            }
        }

        // Batch-level hook checkpoints: spawned tasks fire via `fire_point`
        // without the entity (no snapshot possible inside the task), so one
        // strategy-gated checkpoint per hook type settles here where the
        // entity is available. This is intentionally post-hoc at batch join:
        // unlike the sequential path where the BEFORE checkpoint lands before
        // execution, the parallel BEFORE checkpoint lands after the batch and
        // already contains tool results. Only when at least one call was approved for
        // execution; gate/approval rejections alone never snapshot. An opt-in
        // counts only when its definition passed evaluation in some task
        // (the union above), never on static configuration alone.
        if executed_any {
            AgentHookEmitter::maybe_hook_checkpoint(
                entity.hooks(),
                "BEFORE_TOOL_CALL",
                &fired_hook_ids,
                self.agent_checkpoint.as_deref(),
                entity,
            )
            .await;
            AgentHookEmitter::maybe_hook_checkpoint(
                entity.hooks(),
                "AFTER_TOOL_CALL",
                &fired_hook_ids,
                self.agent_checkpoint.as_deref(),
                entity,
            )
            .await;
        }

        Ok(messages.into_iter().flatten().collect())
    }

    /// Single-tool execution used by the streaming driver. Returns the tool
    /// message (always error-carrying on failure, never a raised error) plus
    /// the typed failure when the call did not succeed, so streaming events
    /// report honest success flags without sniffing the payload text.
    pub async fn execute_single_tool_for_stream(
        &self,
        entity: &AgentLoopEntity,
        tc: &LlmToolCall,
    ) -> (Message, Option<wf_tools::tool_failure::ToolFailure>) {
        if let Some(reason) = self.direct_gate_rejection(entity, &tc.function.name).await {
            return (
                self.build_rejection_message(tc, &reason),
                Some(
                    wf_tools::tool_failure::ToolFailure::new(
                        wf_tools::tool_failure::ToolFailureCode::ApprovalDenied,
                        reason.clone(),
                    )
                    .with_tool(tc.function.name.clone()),
                ),
            );
        }
        let mut ctx = self.run_ctx();
        ctx.cancellation = Some(self.batch_cancellation(entity));
        ctx.owning_parent_execution_id = entity.parent_execution_id().map(|id| id.to_string());
        ctx.parent_link = Some(wf_tools::callback::ParentLink {
            file_scope: self.file_scope.clone(),
            execution_id: entity.id().clone(),
            manager: entity.hierarchy_manager(),
            cancellation: ctx.cancellation.clone(),
            tool_call_id: Some(tc.id.clone()),
            subagent_tx: self.subagent_tx.clone(),
        });
        match run_tool(&ctx, tc, entity.id(), &entity.state).await {
            Ok(msg) => (self.shape_tool_result(tc, msg, true).await, None),
            Err(failure) => {
                let msg = failure_message(
                    &failure,
                    Some(&tc.id),
                    Some(&tc.function.name),
                    workdir_of(&self.file_scope),
                );
                let msg = self.shape_tool_result(tc, msg, false).await;
                (msg, Some(failure))
            }
        }
    }

    async fn execute_single_tool(
        &self,
        entity: &AgentLoopEntity,
        tc: &LlmToolCall,
    ) -> AgentResult<Message> {
        let mut ctx = self.run_ctx();
        ctx.cancellation = Some(self.batch_cancellation(entity));
        ctx.owning_parent_execution_id = entity.parent_execution_id().map(|id| id.to_string());
        ctx.parent_link = Some(wf_tools::callback::ParentLink {
            file_scope: self.file_scope.clone(),
            execution_id: entity.id().clone(),
            manager: entity.hierarchy_manager(),
            cancellation: ctx.cancellation.clone(),
            tool_call_id: Some(tc.id.clone()),
            subagent_tx: self.subagent_tx.clone(),
        });
        let (message, ok) = match run_tool(&ctx, tc, entity.id(), &entity.state).await {
            Ok(message) => (message, true),
            Err(failure) => (
                failure_message(
                    &failure,
                    Some(&tc.id),
                    Some(&tc.function.name),
                    workdir_of(&self.file_scope),
                ),
                false,
            ),
        };
        Ok(self.shape_tool_result(tc, message, ok).await)
    }

    /// Combine the entity abort signal with an optional external cancellation
    /// token. In parallel mode every task observes a child of this token.
    fn batch_cancellation(&self, entity: &AgentLoopEntity) -> CancellationToken {
        let entity_token = entity.get_abort_signal();
        match &self.cancellation {
            None => entity_token,
            Some(external) => {
                let batch = CancellationToken::new();
                let batch_clone = batch.clone();
                let external_clone = external.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        _ = entity_token.cancelled() => batch_clone.cancel(),
                        _ = external_clone.cancelled() => batch_clone.cancel(),
                    }
                });
                batch
            }
        }
    }
}

/// Keep background handoffs out of the model context: the message stored in
/// LLM history retains only the session linkage and follow-up guidance.
/// Non-background results pass through unchanged.
fn compact_background_message(tool_name: &str, mut msg: Message) -> Message {
    let result_text = match &msg.content {
        wf_types::message::MessageContentValue::Text(text) => text.clone(),
        wf_types::message::MessageContentValue::Rich(_) => return msg,
    };
    if let Some(compact) =
        wf_tools::predefined::display::model_result_for(Some(tool_name), &result_text)
    {
        msg.content = wf_types::message::MessageContentValue::Text(compact);
    }
    msg
}
