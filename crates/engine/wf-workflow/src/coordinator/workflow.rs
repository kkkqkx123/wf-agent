use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;
use wf_common::now;
use wf_core::internal_signal::InternalSignalReceiver;
use wf_execution_shared::context::ExecutorContext;
use wf_execution_shared::execution_state::ExecutionStateManager;
use wf_execution_shared::fork::ForkRegistry;
use wf_execution_shared::hooks::types::HookDefinition;
use wf_types::node::StaticNodeType;
use wf_types::workflow_execution::WorkflowGraphStructure;

use crate::checkpoint::WorkflowCheckpointIntegration;
use crate::entity::WorkflowExecutionEntity;
use crate::error::{WorkflowError, WorkflowResult};
use crate::error_branch::ErrorBranchScope;
use crate::graph::GraphTraversal;
use crate::handler::NodeHandler;

mod error_branch_flow;
mod navigation;
mod node_exec;
mod persistence;
mod routing;
mod timeout;
mod variable_injection;

pub struct WorkflowCoordinator {
    pub(super) ctx: ExecutorContext,
    pub(super) entity: Option<Arc<WorkflowExecutionEntity>>,
    pub(super) traversal: GraphTraversal,
    pub(super) handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
    pub(super) current_node_id: Option<String>,
    pub(super) completed_nodes: Vec<String>,
    /// Nodes restored as completed from a checkpoint snapshot. Unlike nodes
    /// completed in this run, restored nodes always skip: the revisit
    /// budget governs free-cycle re-execution within a run, never replay of
    /// a previous run. Active-loop re-execution still takes precedence.
    pub(super) restored_nodes: HashSet<String>,
    pub(super) node_outputs: HashMap<String, Value>,
    pub(super) start_time: i64,
    pub(super) hooks: Vec<HookDefinition>,
    /// Navigation counter for detecting non-loop dead cycles (e.g., cycles in
    /// DAG edges that don't pass through LOOP_START/LOOP_END). Only counts
    /// nodes visited outside loop bodies; the in-loop scope is derived from
    /// the loop state stack on every navigation.
    pub(super) navigation_count: u32,
    /// Navigation counter for detecting loops that execute too many iterations.
    /// Tracks the number of nodes executed within the current loop body.
    pub(super) loop_navigation_count: u32,
    pub(super) total_node_count: u32,
    pub(super) max_navigation_multiplier: u32,
    /// Per-node successful execution counts backing free-cycle revisits.
    /// Linear flows never revisit, so the map stays at one per node there.
    pub(super) node_visit_counts: HashMap<String, u32>,
    /// Nodes skipped without executing since the last execution. A repeat
    /// means the run cycles through skips without progress; the skip path
    /// reports it instead of looping forever. Cleared on every execution.
    pub(super) skip_seen: HashSet<String>,
    /// Max successful executions of one node within a single run. Free
    /// cycles (receiver asking sender to answer again) consume this budget.
    pub(super) cycle_max_revisits_per_node: u32,
    pub(super) checkpoint: Option<WorkflowCheckpointIntegration>,
    /// Optional write point for the persisted `WorkflowExecution` record;
    /// wired by the application (via `wf-api`) so the coordinator persists
    /// the record at execution start and on every terminal exit.
    pub(super) state_manager: Option<ExecutionStateManager>,
    /// Optional live-variable sink for a fork branch execution: after every
    /// completed node the coordinator publishes the branch's public
    /// variables into the fork registry so SYNC nodes can read the source
    /// branch's intermediate state.
    pub(super) fork_branch_progress: Option<(Arc<ForkRegistry>, String)>,
    /// Plugin-contributed node handlers consulted when the builtin map has
    /// no handler for a node type (resolution chain: builtin → plugin).
    /// Built once per execution by the application layer from the plugin
    /// contribution source.
    pub(super) plugin_handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
    /// Receiver for typed internal signals (replaces the `__`-prefixed
    /// variable protocol).
    pub(super) signal_receiver: Option<InternalSignalReceiver>,
    /// Nodes requested for skipping by `InternalSignal::SkipNode`, applied
    /// at dispatch time (one-shot per node).
    pub(super) skipped_nodes: HashSet<String>,
    /// Debug-mode breakpoints (execution input, never graph content).
    /// Empty disables the debug gate entirely; deployments never set it.
    pub(super) debug_breakpoints: Vec<crate::debug::DebugBreakpoint>,
    /// Policy pause gate (execution input, same layer as tool approval
    /// options, never graph content). `None` disables the gate; deployed
    /// runs without a policy behave exactly as before.
    pub(super) policy_pause: Option<crate::policy_pause::PolicyPausePolicy>,
    /// One-shot bypass for the policy pause gate. Holds node ids that
    /// resume already satisfied: the next visit executes instead of
    /// pausing again, later visits re-arm normally.
    pub(super) policy_pause_bypass: HashSet<String>,
    /// Per-node fan-in merge strategies parsed once at construction from
    /// the graph node configs. Only nodes with a valid strategy appear;
    /// absent means the historical source-keyed package. Parsing here keeps
    /// the hot input path free of string parsing and per-visit fallbacks.
    pub(super) merge_strategy_cache: HashMap<String, crate::variable::MergeStrategy>,
    /// Active error-branch variable scope (`None` on the main path). While
    /// set, the branch runs on an overlay cloned from the entry snapshot;
    /// the main-path map stays frozen until an explicit JOIN merge.
    pub(super) error_scope: Option<ErrorBranchScope>,
}

impl WorkflowCoordinator {
    /// Build a coordinator over a workflow graph. The graph is preprocessed
    /// first: EMBED_GRAPH nodes are expanded in place (START -> EMBED_START,
    /// END -> EMBED_END), so runtime executes the flattened structure — the
    /// single execution graph. Preprocessing failures (validation errors,
    /// EMBED_GRAPH constraint violations) reject the workflow up front.
    pub fn new(
        ctx: ExecutorContext,
        graph: WorkflowGraphStructure,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
    ) -> WorkflowResult<Self> {
        let pre = crate::preprocess::preprocess_graph(graph);
        for warning in &pre.warnings {
            tracing::warn!(%warning, "workflow graph consistency warning");
        }
        if !pre.is_valid() {
            let detail = pre
                .validation_errors
                .iter()
                .map(|e| format!("{}: {}", e.field, e.message))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(WorkflowError::GraphError(format!(
                "Workflow preprocessing failed ({} error(s)): {}",
                pre.validation_errors.len(),
                detail
            )));
        }
        Self::new_preprocessed(ctx, pre.graph, handlers)
    }

    /// Build a coordinator over an already-preprocessed (flattened)
    /// execution graph. A fork registry is pre-created for every FORK node
    /// in the graph so fork handlers, branch executions and SYNC/JOIN nodes
    /// share the same live state. ResourceRegistries already inherited from a parent
    /// execution (a fork branch) are kept as-is — the parent pre-created them
    /// for the whole graph, including nested forks.
    pub(super) fn new_preprocessed(
        ctx: ExecutorContext,
        graph: WorkflowGraphStructure,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
    ) -> WorkflowResult<Self> {
        let mut fork_registries = ctx.fork_registries.as_ref().clone();
        for node in &graph.nodes {
            if node.node_type == "FORK" {
                fork_registries
                    .entry(node.id.clone())
                    .or_insert_with(|| Arc::new(ForkRegistry::new()));
            }
        }
        let ctx = ctx.with_fork_registries(Arc::new(fork_registries));

        let traversal = GraphTraversal::new(graph)?;
        let start_node_id = traversal
            .start_node_id()
            .ok_or_else(|| WorkflowError::GraphError("Start node not found".to_string()))?
            .to_string();
        // Parse fan-in merge strategies once: valid names enter the cache,
        // unknown names warn once here instead of on every fan-in visit
        // (registration validation still owns the hard rejection), and a
        // strategy on a node with at most one incoming edge warns since
        // the single/empty shape never consults the cache.
        let mut merge_strategy_cache = HashMap::new();
        for node in traversal.graph().nodes.iter() {
            let Some(raw) = node
                .inner
                .get(crate::variable::MERGE_STRATEGY_CONFIG_KEY)
                .and_then(|v| v.as_str())
            else {
                continue;
            };
            match crate::variable::parse_merge_strategy(Some(raw)) {
                Ok(strategy) => {
                    if traversal.get_incoming_edges(&node.id).len() <= 1 {
                        tracing::warn!(
                            node_id = node.id.as_str(),
                            strategy = raw,
                            "merge strategy declared on a node with at most one incoming edge; the single-input shape ignores it"
                        );
                    }
                    merge_strategy_cache.insert(node.id.clone(), strategy);
                }
                Err(reason) => {
                    tracing::warn!(
                        node_id = node.id.as_str(),
                        reason = reason.as_str(),
                        "fan-in merge strategy unparsable; keeping source-keyed package"
                    );
                }
            }
        }

        let total_node_count = traversal.node_count() as u32;
        let max_navigation_multiplier = ctx.options.max_navigation_multiplier.unwrap_or(5);
        let cycle_max_revisits_per_node = ctx
            .options
            .cycle_max_revisits_per_node
            .unwrap_or(max_navigation_multiplier);

        // Publish the runtime-injected loop iteration cap through the shared
        // variable table so LOOP_START handlers resolve it per execution.
        // Absent, handlers fall back to the engine's built-in constant.
        if let Some(cap) = ctx.options.loop_max_iterations_cap {
            ctx.variables.insert(
                crate::loop_state::LOOP_MAX_ITERATIONS_CAP_KEY.to_string(),
                Value::from(cap),
            );
        }

        let signal_receiver = ctx.signal_bus.as_ref().map(|bus| bus.subscribe());

        // The policy declaration rides the execution options, so every
        // coordinator built from the same options arms the same gate: fresh
        // runs, resumes read back from the stored record, and fork branches.
        // An executor-level policy still overrides through
        // `with_policy_pause`, which tests and embedders use directly.
        let policy_pause = ctx.options.policy_pause.clone();

        if let Some(max_execution_time) = ctx.options.max_execution_time {
            if max_execution_time > 0 {
                if let Some(ref metrics) = ctx.metrics {
                    metrics.timeout().record_registration(
                        "workflow_wall_clock",
                        max_execution_time as f64,
                        &ctx.execution_id.to_string(),
                    );
                }
            }
        }

        Ok(Self {
            ctx,
            entity: None,
            traversal,
            handlers,
            current_node_id: Some(start_node_id),
            completed_nodes: Vec::new(),
            restored_nodes: HashSet::new(),
            node_outputs: HashMap::new(),
            start_time: now(),
            hooks: Vec::new(),
            navigation_count: 0,
            loop_navigation_count: 0,
            total_node_count,
            max_navigation_multiplier,
            node_visit_counts: HashMap::new(),
            skip_seen: HashSet::new(),
            cycle_max_revisits_per_node,
            checkpoint: None,
            state_manager: None,
            fork_branch_progress: None,
            plugin_handlers: Arc::new(HashMap::new()),
            signal_receiver,
            skipped_nodes: HashSet::new(),
            debug_breakpoints: Vec::new(),
            policy_pause,
            policy_pause_bypass: HashSet::new(),
            merge_strategy_cache,
            error_scope: None,
        })
    }

    /// Attach plugin-contributed node handlers used as fallback when the
    /// builtin handler map has no entry for a node type.
    pub fn with_plugin_handlers(
        mut self,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
    ) -> Self {
        self.plugin_handlers = handlers;
        self
    }

    /// Resolve the handler for a node type: builtin map first, then the
    /// plugin-contributed fallback map (builtin → plugin resolution chain).
    pub(super) fn resolve_node_handler(
        &self,
        node_type: &StaticNodeType,
    ) -> Option<&dyn NodeHandler> {
        self.handlers
            .get(node_type)
            .map(|h| h.as_ref())
            .or_else(|| self.plugin_handlers.get(node_type).map(|h| h.as_ref()))
    }

    pub fn with_entity(mut self, entity: WorkflowExecutionEntity) -> Self {
        let entity = Arc::new(entity);
        self.completed_nodes = {
            if let Ok(state) = entity.state.try_read() {
                state.completed_nodes().to_vec()
            } else {
                Vec::new()
            }
        };
        self.node_visit_counts = Self::visit_counts_from_completed(&self.completed_nodes);
        self.entity = Some(entity);
        self
    }

    /// Like [`WorkflowCoordinator::with_entity`], but accepts a shared
    /// `Arc` so callers can keep a handle to pause/resume/cancel the
    /// execution through the same entity the coordinator drives.
    pub fn with_entity_arc(mut self, entity: Arc<WorkflowExecutionEntity>) -> Self {
        self.completed_nodes = {
            if let Ok(state) = entity.state.try_read() {
                state.completed_nodes().to_vec()
            } else {
                Vec::new()
            }
        };
        self.node_visit_counts = Self::visit_counts_from_completed(&self.completed_nodes);
        self.entity = Some(entity);
        self
    }

    pub fn with_hooks(mut self, hooks: Vec<HookDefinition>) -> Self {
        self.hooks = hooks;
        self
    }

    pub fn with_checkpoint(mut self, checkpoint: WorkflowCheckpointIntegration) -> Self {
        self.ctx.checkpoint_scope = Some(checkpoint.scope());
        self.checkpoint = Some(checkpoint.with_fork_registries(self.ctx.fork_registries.clone()));
        self
    }

    /// Wire the execution state manager used to persist the
    /// `WorkflowExecution` record. Without it the execution is driven fully in
    /// memory and nothing is written to the execution store.
    pub fn with_state_manager(mut self, state_manager: ExecutionStateManager) -> Self {
        self.state_manager = Some(state_manager);
        self
    }

    /// Publish this execution's public variables into the fork registry
    /// after every completed node. Used by fork branch executions so SYNC
    /// nodes can read the source branch's intermediate state.
    pub fn with_fork_branch_progress(
        mut self,
        registry: Arc<ForkRegistry>,
        path_id: String,
    ) -> Self {
        self.fork_branch_progress = Some((registry, path_id));
        self
    }

    /// Attach debug-mode breakpoints for this run. Empty keeps the gate
    /// disabled; breakpoints never persist into checkpoints or graphs.
    pub fn with_debug_breakpoints(
        mut self,
        breakpoints: Vec<crate::debug::DebugBreakpoint>,
    ) -> Self {
        self.debug_breakpoints = breakpoints;
        self
    }

    /// Attach the policy pause gate for this run. `None` disables the
    /// gate; the policy never enters the graph definition or the
    /// checkpoint snapshot.
    pub fn with_policy_pause(
        mut self,
        policy: Option<crate::policy_pause::PolicyPausePolicy>,
    ) -> Self {
        self.policy_pause = policy;
        self
    }

    /// Bypass the policy pause gate once for one node. Resume uses this
    /// for the checkpointed node it already satisfied; the node executes
    /// on the next visit while later visits re-arm normally.
    pub fn with_policy_pause_bypass(mut self, node_id: String) -> Self {
        self.policy_pause_bypass.insert(node_id);
        self
    }

    pub fn completed_nodes(&self) -> &[String] {
        &self.completed_nodes
    }

    /// Rebuild per-node visit counts from the completed list. Duplicates
    /// come from free-cycle revisits, so frequencies are the budget basis.
    fn visit_counts_from_completed(completed: &[String]) -> HashMap<String, u32> {
        let mut counts = HashMap::new();
        for node_id in completed {
            *counts.entry(node_id.clone()).or_insert(0) += 1;
        }
        counts
    }

    /// Resume from a restored checkpoint snapshot: seed completed node
    /// outputs and restart at the checkpointed node. Nodes restored from the
    /// snapshot always skip (their outputs feed the edges downstream);
    /// only nodes completed in this run consume the revisit budget.
    pub fn resume_from(
        &mut self,
        snapshot: &wf_types::checkpoint::workflow::WorkflowExecutionStateSnapshot,
    ) {
        if let Some(node_results) = &snapshot.node_results {
            for (node_id, output) in node_results {
                self.node_outputs.insert(node_id.clone(), output.clone());
                if !self.completed_nodes.contains(node_id) {
                    self.completed_nodes.push(node_id.clone());
                }
                self.restored_nodes.insert(node_id.clone());
            }
        }
        if let Some(node_id) = &snapshot.current_node_id {
            if !self.completed_nodes.contains(node_id) {
                self.current_node_id = Some(node_id.clone());
            }
        }
        self.node_visit_counts = Self::visit_counts_from_completed(&self.completed_nodes);
    }

    /// Drive the workflow graph to completion.
    ///
    /// Persists the `WorkflowExecution` record through the wired state manager
    /// in two phases: a start record before the nodes run and a final record
    /// after the execution reaches a terminal state (completed / failed /
    /// cancelled / paused). Phase-based writes keep the record consistent with
    /// the live entity state on every exit path.
    /// Freeze the run at a debug breakpoint: audit the stop as a debug
    /// pause (distinct from business pauses), publish a dedicated debug
    /// event for subscribers, and persist a checkpoint when one is wired.
    /// The caller returns the pause as control flow.
    async fn pause_at_debug_breakpoint(
        &mut self,
        entity: &WorkflowExecutionEntity,
        node_id: &str,
        position: crate::debug::DebugBreakpointPosition,
    ) {
        entity
            .state
            .write()
            .await
            .record_interruption(serde_json::json!({
                "type": "debug_breakpoint",
                "node_id": node_id,
                "position": position.label(),
            }));
        self.emit_event(
            self.ctx.event_bus.as_deref(),
            wf_types::events::EventType::WorkflowDebugBreakpointHit,
            entity,
            &serde_json::json!({
                "node_id": node_id,
                "position": position.label(),
            }),
        )
        .await;
        if let Some(ref mut cp) = self.checkpoint {
            cp.on_pause(entity).await;
        }
    }

    /// Freeze the run at a policy pause: audit the stop as a policy pause
    /// (distinct from business, approval-wait and debug pauses), persist
    /// a checkpoint when one is wired, and mark the approval-wait clock
    /// so the parked wait never consumes the wall-clock budget.
    async fn pause_at_policy_pause(
        &mut self,
        entity: &WorkflowExecutionEntity,
        node_id: &str,
        node_type: &str,
    ) {
        crate::execution_budgets::begin_approval_wait(entity.variables());
        entity
            .state
            .write()
            .await
            .record_interruption(serde_json::json!({
                "type": "policy_pause",
                "node_id": node_id,
                "node_type": node_type,
            }));
        self.emit_event(
            self.ctx.event_bus.as_deref(),
            wf_types::events::EventType::WorkflowExecutionPaused,
            entity,
            &serde_json::json!({
                "node_id": node_id,
                "node_type": node_type,
                "reason": "policy_pause",
            }),
        )
        .await;
        if let Some(ref mut cp) = self.checkpoint {
            cp.on_pause(entity).await;
        }
    }

    pub async fn execute(&mut self) -> WorkflowResult<Value> {
        self.persist_start().await;
        self.execute_workflow_scope_hook("WORKFLOW_BEFORE").await;
        let result = self.execute_inner().await;
        match &result {
            Ok(output) => {
                self.execute_workflow_scope_hook("WORKFLOW_AFTER").await;
                self.persist_final(Some(output)).await;
                if let Some(entity) = self.entity.as_ref() {
                    self.emit_event(
                        self.ctx.event_bus.as_deref(),
                        wf_types::events::EventType::WorkflowExecutionCompleted,
                        entity,
                        &serde_json::json!({
                            "execution_time": now() - self.start_time,
                            "node_count": self.completed_nodes.len(),
                        }),
                    )
                    .await;
                    if let Some(ref mut cp) = self.checkpoint {
                        cp.on_workflow_end(entity).await;
                    }
                }
            }
            Err(_) => self.persist_final(None).await,
        }
        result
    }

    async fn execute_inner(&mut self) -> WorkflowResult<Value> {
        let entity = self.entity.clone().ok_or_else(|| {
            WorkflowError::CoordinatorError("Entity not set on WorkflowCoordinator".to_string())
        })?;

        // A freshly built entity is still `Created`; start it before the
        // loop so the terminal `complete()` transition is legal. Resumed
        // entities already hold `Running`, where the transition is
        // idempotent.
        entity.state.write().await.start()?;

        let event_bus: Option<Arc<wf_core::EventBus>> = self.ctx.event_bus.clone();
        let event_bus_ref = event_bus.as_deref();

        self.emit_event(
            event_bus_ref,
            wf_types::events::EventType::WorkflowExecutionStarted,
            &entity,
            &serde_json::json!({
                "workflow_id": self.ctx.workflow_id,
            }),
        )
        .await;

        if let Some(ref mut cp) = self.checkpoint {
            cp.on_workflow_start(&entity).await;
        }

        let node_timeout = self.ctx.options.node_timeout;

        let terminal_node_id = loop {
            let node_id = self.current_node_id.clone().ok_or_else(|| {
                WorkflowError::CoordinatorError("No current node to dispatch".to_string())
            })?;

            // Trigger actions publish typed signals; translate them before
            // the gate so signals from the preceding node are observed here.
            self.process_trigger_effects(&entity).await;
            self.check_interruption_and_timeout(&entity, event_bus_ref, &node_id)
                .await?;

            // Node-boundary injection: pending external updates land here,
            // after the pause/cancel gate and before navigation, skip and
            // routing decisions, so the next node observes them.
            self.apply_pending_variable_injections(&entity).await;

            if let Some(max) = self.ctx.options.max_steps {
                if self.completed_nodes.len() as u32 >= max {
                    return Err(WorkflowError::CoordinatorError(format!(
                        "execution exceeded max_steps ({max}) before reaching an END node"
                    )));
                }
            }

            self.check_navigation_backstop(&node_id)?;

            match self
                .skip_completed_node(&entity, event_bus_ref, &node_id)
                .await?
            {
                navigation::NodeDispatch::Skip => continue,
                navigation::NodeDispatch::Terminal => break node_id,
                navigation::NodeDispatch::Execute => {}
            }

            if self.skipped_nodes.remove(&node_id) {
                // Trigger-requested skip (InternalSignal::SkipNode): the
                // node is not executed; navigate from its outgoing edges.
                match self.determine_next_node_without_output().await? {
                    Some(next) => {
                        self.current_node_id = Some(next);
                        continue;
                    }
                    None => break node_id,
                }
            }

            // Any node reaching execution is forward progress: clear the
            // skip-repeat guard so later skips start a fresh watch.
            self.skip_seen.clear();

            // Debug-mode breakpoint (before): freeze before execution so an
            // operator can inspect the checkpoint and resume with a patch.
            // Independent of the business pause gate; disabled when empty.
            if crate::debug::matching_before(&self.debug_breakpoints, &node_id) {
                self.pause_at_debug_breakpoint(
                    &entity,
                    &node_id,
                    crate::debug::DebugBreakpointPosition::Before,
                )
                .await;
                return Err(WorkflowError::ExecutionPaused(format!(
                    "debug breakpoint before node '{node_id}'"
                )));
            }

            entity
                .state
                .write()
                .await
                .set_current_node(Some(node_id.clone()));

            let node = self.traversal.get_node(&node_id).ok_or_else(|| {
                WorkflowError::GraphError(format!("Node {} not found in graph", node_id))
            })?;

            let node_type = routing::parse_node_type(&node.node_type)?;
            let node_type_str = node.node_type.clone();
            // Policy pause gate: execution input by node id or node type,
            // adjacent to but independent of the interruption and debug
            // gates. A hit freezes before execution through the checkpoint
            // channel; with no policy the run behaves exactly as before.
            // A resume bypass consumes one visit so a payload resume does
            // not pause again on the node it already satisfied.
            let bypassed = self.policy_pause_bypass.remove(&node_id);
            if !bypassed
                && self
                    .policy_pause
                    .as_ref()
                    .is_some_and(|policy| policy.matches(&node_id, &node_type_str))
            {
                self.pause_at_policy_pause(&entity, &node_id, &node_type_str)
                    .await;
                return Err(WorkflowError::ExecutionPaused(format!(
                    "policy pause before node '{node_id}'"
                )));
            }
            let checkpoint_config = timeout::node_checkpoint_config(&node_id, &node.inner)?;
            let force_checkpoint_before =
                timeout::node_force_checkpoint(&node.inner, "checkpoint_before_execute");
            let force_checkpoint_after =
                timeout::node_force_checkpoint(&node.inner, "checkpoint_after_execute");

            if let Some(ref mut cp) = self.checkpoint {
                cp.on_node_before(&entity, checkpoint_config.as_ref(), force_checkpoint_before)
                    .await;
            }
            // BEFORE_EXECUTE hook opt-in checkpoints settle inside the node
            // execution right after the BEFORE fire (see `NodeCoordinator`),
            // so only definitions that passed evaluation request a snapshot;
            // a later veto still denies the node via the fire summary.

            let mut node_ctx = self.build_node_context(&node_id, &node_type).await?;

            let metrics = self.ctx.metrics.clone();
            let node_metrics = metrics.as_ref().map(|m| m.node());
            if let Some(node_metrics) = &node_metrics {
                node_metrics.record_execution_start(&node_id, &node_type_str);
            }
            let node_start = wf_common::now();

            let attempt = node_exec::NodeAttempt {
                entity: &entity,
                node_id: node_id.as_str(),
                node_type: &node_type,
            };

            let result = self
                .execute_node_with_retry(&attempt, node, &mut node_ctx, event_bus_ref, node_timeout)
                .await;
            let node_duration_ms = (wf_common::now() - node_start) as f64;

            let outcome = node_exec::NodeOutcome {
                node_type_str: &node_type_str,
                metrics: node_metrics.as_deref(),
                start: node_start,
                duration_ms: node_duration_ms,
                checkpoint_config,
                force_checkpoint_after,
            };

            match result {
                Ok(output) => {
                    self.record_node_success(&attempt, &outcome, &node_ctx, &output)
                        .await?;
                    // Debug-mode breakpoint (after): the node already
                    // completed, so a resume skips it via the completed set.
                    if crate::debug::matching_after(&self.debug_breakpoints, &node_id) {
                        self.pause_at_debug_breakpoint(
                            &entity,
                            &node_id,
                            crate::debug::DebugBreakpointPosition::After,
                        )
                        .await;
                        return Err(WorkflowError::ExecutionPaused(format!(
                            "debug breakpoint after node '{node_id}'"
                        )));
                    }
                    match self.determine_next_node(&output).await {
                        Ok(Some(next)) => self.current_node_id = Some(next),
                        Ok(None) => break node_id,
                        Err(navigation_error) => {
                            // Unified navigation rejection (unknown
                            // handler-proposed hop or missing edge): route as
                            // a routing failure through the error branch
                            // instead of advancing silently.
                            match self
                                .route_node_failure(
                                    &entity,
                                    event_bus_ref,
                                    &node_id,
                                    &node_type_str,
                                    &navigation_error,
                                )
                                .await?
                            {
                                crate::error_branch::ErrorFailureAction::Continue => {}
                                crate::error_branch::ErrorFailureAction::Suspended(suspend_err) => {
                                    return Err(suspend_err)
                                }
                                crate::error_branch::ErrorFailureAction::Interrupt => {
                                    return Err(navigation_error);
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    self.record_node_failure(&attempt, &outcome, &node_ctx, &e)
                        .await;
                    match self
                        .route_node_failure(&entity, event_bus_ref, &node_id, &node_type_str, &e)
                        .await?
                    {
                        crate::error_branch::ErrorFailureAction::Continue => {}
                        crate::error_branch::ErrorFailureAction::Suspended(suspend_err) => {
                            return Err(suspend_err);
                        }
                        crate::error_branch::ErrorFailureAction::Interrupt => {
                            // A handler may have paused the execution as the terminal
                            // handling of a failure it must not absorb (a context
                            // compression failure, for instance). End the run through
                            // the standard paused protocol so the outcome is recorded
                            // as paused-for-handling instead of a plain node failure.
                            if matches!(
                                entity.interruption().check(),
                                Some(wf_core::interruption::InterruptionSignal::Pause)
                            ) {
                                self.check_interruption_and_timeout(
                                    &entity,
                                    event_bus_ref,
                                    &node_id,
                                )
                                .await?;
                            }
                            return Err(e);
                        }
                    }
                }
            }
        };

        let result = self.compute_final_output();
        // A branch that reaches the end without an explicit JOIN merge keeps
        // the default no-write-back rule: drop the overlay and its error
        // namespace instead of leaking branch writes into the main path.
        self.discard_error_scope();
        // Signals published while the terminal node ran must be honored
        // before the run commits its completed state.
        self.process_trigger_effects(&entity).await;
        self.check_interruption_and_timeout(&entity, event_bus_ref, &terminal_node_id)
            .await?;

        entity.state.write().await.complete()?;
        entity.set_output(result.clone()).await;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicU32, Ordering};
    use wf_tools::registry::ToolRegistry;
    use wf_types::execution::RetryPolicy;
    use wf_types::workflow::EdgeType;
    use wf_types::workflow_execution::{WorkflowEdge, WorkflowExecutionOptions, WorkflowNode};

    fn node(id: &str, node_type: &str, inner: Value) -> WorkflowNode {
        WorkflowNode {
            id: id.to_string(),
            name: Some(id.to_string()),
            node_type: node_type.to_string(),
            inner,
        }
    }

    fn edge(source: &str, target: &str) -> WorkflowEdge {
        WorkflowEdge {
            id: format!("{}-{}", source, target),
            source_node_id: source.to_string(),
            target_node_id: target.to_string(),
            r#type: EdgeType::Default,
            condition: None,
            label: None,
            description: None,
            error_route: None,
        }
    }

    fn graph(nodes: Vec<WorkflowNode>) -> WorkflowGraphStructure {
        WorkflowGraphStructure {
            edges: nodes.windows(2).map(|w| edge(&w[0].id, &w[1].id)).collect(),
            nodes,
            start_node_id: Some("start".to_string()),
            end_node_ids: vec!["end".to_string()],
            error_default: None,
        }
    }

    #[test]
    fn node_timeout_seconds_is_applied_as_seconds() {
        let n = node("x", "LLM", serde_json::json!({ "timeout_seconds": 2 }));
        let dur =
            timeout::resolve_node_timeout(&n, &StaticNodeType::Llm, None).expect("configured");
        assert_eq!(dur, std::time::Duration::from_secs(2));
    }

    #[test]
    fn node_timeout_priority_order() {
        let n = node("x", "LLM", serde_json::json!({ "timeout_seconds": 5 }));
        let dur = timeout::resolve_node_timeout(&n, &StaticNodeType::Llm, Some(1000))
            .expect("configured");
        assert_eq!(dur, std::time::Duration::from_secs(5));
        let n = node("x", "LLM", serde_json::json!({}));
        let dur = timeout::resolve_node_timeout(&n, &StaticNodeType::Llm, Some(1000))
            .expect("configured");
        assert_eq!(dur, std::time::Duration::from_millis(1000));
    }

    #[test]
    fn long_running_nodes_skip_the_engine_fallback_only() {
        let n = node("x", "AGENT_LOOP", serde_json::json!({}));
        assert_eq!(
            timeout::resolve_node_timeout(&n, &StaticNodeType::AgentLoop, None),
            None
        );
        let dur = timeout::resolve_node_timeout(&n, &StaticNodeType::AgentLoop, Some(7000))
            .expect("explicit default still applies");
        assert_eq!(dur, std::time::Duration::from_millis(7000));
        let n = node("x", "LLM", serde_json::json!({}));
        let dur = timeout::resolve_node_timeout(&n, &StaticNodeType::Llm, None)
            .expect("fallback applies");
        assert_eq!(
            dur,
            std::time::Duration::from_millis(timeout::DEFAULT_NODE_TIMEOUT_MS)
        );
    }

    #[test]
    fn zero_node_timeout_disables_the_wall_clock_bound() {
        let n = node("x", "LLM", serde_json::json!({ "timeout_seconds": 0 }));
        assert_eq!(
            timeout::resolve_node_timeout(&n, &StaticNodeType::Llm, Some(1000)),
            None
        );
        let n = node("x", "LLM", serde_json::json!({}));
        assert_eq!(
            timeout::resolve_node_timeout(&n, &StaticNodeType::Llm, Some(0)),
            None
        );
        let n = node("x", "AGENT_LOOP", serde_json::json!({}));
        assert_eq!(
            timeout::resolve_node_timeout(&n, &StaticNodeType::AgentLoop, Some(0)),
            None
        );
    }

    fn options() -> WorkflowExecutionOptions {
        WorkflowExecutionOptions {
            policy_pause: None,
            file_scope: None,
            input: None,
            max_steps: None,
            timeout: None,
            max_execution_time: None,
            enable_checkpoints: Some(false),
            node_timeout: None,
            max_pause_duration: None,
            max_navigation_multiplier: None,
            loop_max_iterations_cap: None,
            cycle_max_revisits_per_node: None,
        }
    }

    async fn run(
        g: WorkflowGraphStructure,
        opts: WorkflowExecutionOptions,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
    ) -> WorkflowResult<Value> {
        let exec_ctx = ExecutorContext::new(
            wf_common::generate_id(),
            wf_common::generate_id(),
            None,
            Arc::new(ToolRegistry::new()),
            opts,
        );
        let entity = WorkflowExecutionEntity::new(
            exec_ctx.execution_id.clone(),
            exec_ctx.workflow_id.clone(),
        );
        let mut coordinator = WorkflowCoordinator::new(exec_ctx, g, handlers)?.with_entity(entity);
        coordinator.execute().await
    }

    fn base_handlers(
        extra: Vec<(StaticNodeType, Box<dyn NodeHandler>)>,
    ) -> Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>> {
        let mut map: HashMap<StaticNodeType, Box<dyn NodeHandler>> = HashMap::new();
        map.insert(
            StaticNodeType::Start,
            Box::new(crate::handler::start_end::StartHandler),
        );
        map.insert(
            StaticNodeType::End,
            Box::new(crate::handler::start_end::EndHandler),
        );
        for (ty, handler) in extra {
            map.insert(ty, handler);
        }
        Arc::new(map)
    }

    struct AlwaysFailingHandler;

    #[async_trait]
    impl NodeHandler for AlwaysFailingHandler {
        fn node_type(&self) -> StaticNodeType {
            StaticNodeType::Variable
        }

        async fn execute(
            &self,
            _ctx: &mut wf_execution_shared::context::NodeExecutionContext,
        ) -> wf_execution_shared::error::ExecutionSharedResult<
            wf_execution_shared::context::NodeExecutionResult,
        > {
            Err(WorkflowError::OperationError("always fails".to_string()).into())
        }
    }

    fn passthrough_handlers() -> Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>> {
        base_handlers(vec![(
            StaticNodeType::Variable,
            Box::new(PassthroughHandler) as Box<dyn NodeHandler>,
        )])
    }

    fn conditional_edge(source: &str, target: &str, condition: &str) -> WorkflowEdge {
        WorkflowEdge {
            condition: Some(condition.to_string()),
            ..edge(source, target)
        }
    }

    #[tokio::test]
    async fn max_steps_before_end_rejects_completion() {
        let g = graph(vec![
            node("start", "START", Value::Null),
            node("step", "VARIABLE", Value::Null),
            node("end", "END", Value::Null),
        ]);
        let opts = WorkflowExecutionOptions {
            max_steps: Some(1),
            ..options()
        };
        let err = run(g, opts, passthrough_handlers())
            .await
            .expect_err("step budget exhaustion is not a completion");
        assert!(err.to_string().contains("max_steps"));
    }

    #[tokio::test]
    async fn unmatched_conditional_edge_rejects_completion() {
        let g = WorkflowGraphStructure {
            nodes: vec![
                node("start", "START", Value::Null),
                node("end_a", "END", Value::Null),
                node("end_b", "END", Value::Null),
            ],
            edges: vec![
                conditional_edge("start", "end_a", "eq(1, 2)"),
                conditional_edge("start", "end_b", "eq(3, 4)"),
            ],
            start_node_id: Some("start".to_string()),
            end_node_ids: vec!["end_a".to_string(), "end_b".to_string()],
            error_default: None,
        };
        let err = run(g, options(), passthrough_handlers())
            .await
            .expect_err("no matching edge is not a completion");
        assert!(err.to_string().contains("no matching outgoing edge"));
    }

    #[tokio::test]
    async fn multi_end_output_is_raw_reached_end_output() {
        let g = WorkflowGraphStructure {
            nodes: vec![
                node("start", "START", Value::Null),
                node("end_a", "END", Value::Null),
                node("end_b", "END", Value::Null),
            ],
            edges: vec![
                conditional_edge("start", "end_a", "eq(1, 2)"),
                edge("start", "end_b"),
            ],
            start_node_id: Some("start".to_string()),
            end_node_ids: vec!["end_a".to_string(), "end_b".to_string()],
            error_default: None,
        };
        let opts = WorkflowExecutionOptions {
            input: Some(serde_json::json!({ "ok": true })),
            ..options()
        };
        let output = run(g, opts, base_handlers(vec![]))
            .await
            .expect("reachable unconditional end completes");
        assert_eq!(output, serde_json::json!({ "ok": true }));
    }

    #[tokio::test]
    async fn terminal_node_ignores_handler_proposed_hop() {
        let g = graph(vec![
            node("start", "START", Value::Null),
            node("end", "END", Value::Null),
        ]);
        let exec_ctx = ExecutorContext::new(
            wf_common::generate_id(),
            wf_common::generate_id(),
            None,
            Arc::new(ToolRegistry::new()),
            options(),
        );
        let mut coordinator = WorkflowCoordinator::new(exec_ctx, g, base_handlers(vec![]))
            .expect("coordinator builds");
        coordinator.current_node_id = Some("end".to_string());
        let proposed = wf_execution_shared::context::NodeExecutionResult::with_next_nodes(
            Value::Null,
            vec!["start".to_string()],
        );
        let next = coordinator
            .determine_next_node(&proposed)
            .await
            .expect("terminal routing succeeds");
        assert_eq!(next, None);
    }

    #[tokio::test]
    async fn node_failure_propagates() {
        let handlers = base_handlers(vec![(
            StaticNodeType::Variable,
            Box::new(AlwaysFailingHandler) as Box<dyn NodeHandler>,
        )]);
        let g = graph(vec![
            node("start", "START", Value::Null),
            node("flaky", "VARIABLE", Value::Null),
            node("end", "END", Value::Null),
        ]);
        let result = run(g, options(), handlers).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("always fails"));
    }

    #[tokio::test]
    async fn failed_node_writes_structured_error_records() {
        let handlers = base_handlers(vec![(
            StaticNodeType::Variable,
            Box::new(AlwaysFailingHandler) as Box<dyn NodeHandler>,
        )]);
        let g = graph(vec![
            node("start", "START", Value::Null),
            node("flaky", "VARIABLE", Value::Null),
            node("end", "END", Value::Null),
        ]);
        let exec_ctx = ExecutorContext::new(
            wf_common::generate_id(),
            wf_common::generate_id(),
            None,
            Arc::new(ToolRegistry::new()),
            options(),
        );
        let entity = WorkflowExecutionEntity::new(
            exec_ctx.execution_id.clone(),
            exec_ctx.workflow_id.clone(),
        );
        let mut coordinator = WorkflowCoordinator::new(exec_ctx, g, handlers)
            .unwrap()
            .with_entity(entity);
        assert!(coordinator.execute().await.is_err());

        let entity = coordinator.entity.as_ref().unwrap();
        let state = entity.state.read().await;
        let records = state.error_records();
        assert_eq!(records.len(), 1, "a failed node writes one record");
        assert_eq!(records[0].node_id.as_deref(), Some("flaky"));
        assert!(records[0].error.contains("always fails"));
        assert!(records[0].error_type.is_some());
        assert!(records[0].parent_error_id.is_none());
        assert_eq!(records[0].root_cause_id, records[0].id);
        assert_eq!(records[0].error_chain, vec![records[0].id.clone()]);
    }

    struct PassthroughHandler;

    #[async_trait]
    impl NodeHandler for PassthroughHandler {
        fn node_type(&self) -> StaticNodeType {
            StaticNodeType::Variable
        }

        async fn execute(
            &self,
            ctx: &mut wf_execution_shared::context::NodeExecutionContext,
        ) -> wf_execution_shared::error::ExecutionSharedResult<
            wf_execution_shared::context::NodeExecutionResult,
        > {
            Ok(wf_execution_shared::context::NodeExecutionResult::simple(
                ctx.input.clone(),
            ))
        }
    }

    #[tokio::test]
    async fn navigation_backstop_respects_configured_multiplier() {
        // a -> b -> a structural cycle without any LOOP node: only the
        // navigation backstop can stop it, and the configured multiplier
        // bounds how far it gets before aborting.
        let handlers = base_handlers(vec![(
            StaticNodeType::Variable,
            Box::new(PassthroughHandler) as Box<dyn NodeHandler>,
        )]);
        let g = WorkflowGraphStructure {
            nodes: vec![
                node("start", "START", Value::Null),
                node("a", "VARIABLE", Value::Null),
                node("b", "VARIABLE", Value::Null),
            ],
            edges: vec![edge("start", "a"), edge("a", "b"), edge("b", "a")],
            start_node_id: Some("start".to_string()),
            end_node_ids: vec![],
            error_default: None,
        };

        // Default multiplier (5): max_allowed = 3 * 5 = 15 navigations.
        let err = run(g.clone(), options(), handlers.clone())
            .await
            .expect_err("the cycle must trip the navigation backstop");
        assert!(
            err.to_string().contains("Infinite loop detected"),
            "unexpected error: {err}"
        );

        // Multiplier 1: max_allowed = 3 * 1 = 3 navigations — the cycle is
        // caught much earlier.
        let mut opts = options();
        opts.max_navigation_multiplier = Some(1);
        let err = run(g, opts, handlers)
            .await
            .expect_err("the cycle must trip the navigation backstop");
        let text = err.to_string();
        assert!(
            text.contains("Infinite loop detected") && text.contains("max 3"),
            "multiplier 1 must bound navigations to 3, got: {text}"
        );
    }

    #[tokio::test]
    async fn invalid_node_checkpoint_config_fails_with_structured_error() {
        let handlers = base_handlers(vec![(
            StaticNodeType::Variable,
            Box::new(AlwaysFailingHandler) as Box<dyn NodeHandler>,
        )]);
        let g = graph(vec![
            node("start", "START", Value::Null),
            node(
                "cp_node",
                "VARIABLE",
                serde_json::json!({
                    "checkpoint": {"everyNNodes": "not-a-number"},
                }),
            ),
            node("end", "END", Value::Null),
        ]);
        let err = run(g, options(), handlers)
            .await
            .expect_err("invalid checkpoint config must fail");
        let text = err.to_string();
        assert!(
            text.contains("Config error")
                && text.contains("cp_node")
                && text.contains("checkpoint"),
            "error must carry node id and field path: {text}"
        );
    }

    #[tokio::test]
    async fn node_input_shape_distinguishes_single_vs_merged() {
        struct CaptureHandler {
            shapes:
                std::sync::Arc<std::sync::Mutex<Vec<wf_execution_shared::context::NodeInputShape>>>,
        }

        #[async_trait]
        impl NodeHandler for CaptureHandler {
            fn node_type(&self) -> StaticNodeType {
                StaticNodeType::Variable
            }

            async fn execute(
                &self,
                ctx: &mut wf_execution_shared::context::NodeExecutionContext,
            ) -> wf_execution_shared::error::ExecutionSharedResult<
                wf_execution_shared::context::NodeExecutionResult,
            > {
                self.shapes.lock().unwrap().push(ctx.input_shape);
                Ok(wf_execution_shared::context::NodeExecutionResult::simple(
                    ctx.input.clone(),
                ))
            }
        }

        let shapes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let handlers = base_handlers(vec![(
            StaticNodeType::Variable,
            Box::new(CaptureHandler {
                shapes: shapes.clone(),
            }) as Box<dyn NodeHandler>,
        )]);

        // Linear chain: single incoming edge -> Single shape.
        let g1 = graph(vec![
            node("start", "START", Value::Null),
            node("v1", "VARIABLE", Value::Null),
            node("end", "END", Value::Null),
        ]);
        run(g1, options(), handlers.clone()).await.unwrap();
        assert_eq!(
            shapes.lock().unwrap().as_slice(),
            &[wf_execution_shared::context::NodeInputShape::Single]
        );

        // Direct `compute_node_input` contract for the merged fan-in case
        // (the linear navigator never schedules two parallel sources, so the
        // merged shape is exercised on the method directly).
        let nodes = vec![
            node("start", "START", Value::Null),
            node("a", "VARIABLE", Value::Null),
            node("b", "VARIABLE", Value::Null),
            node("join_v", "VARIABLE", Value::Null),
        ];
        let g2 = WorkflowGraphStructure {
            nodes,
            edges: vec![
                edge("start", "a"),
                edge("start", "b"),
                edge("a", "join_v"),
                edge("b", "join_v"),
            ],
            start_node_id: Some("start".to_string()),
            end_node_ids: vec!["join_v".to_string()],
            error_default: None,
        };
        let exec_ctx = ExecutorContext::new(
            wf_common::generate_id(),
            wf_common::generate_id(),
            None,
            Arc::new(ToolRegistry::new()),
            options(),
        );
        // `new_preprocessed` skips the reachability pre-check.
        let mut coordinator = WorkflowCoordinator::new_preprocessed(exec_ctx, g2, handlers)
            .unwrap()
            .with_entity(WorkflowExecutionEntity::new(
                wf_common::generate_id(),
                wf_common::generate_id(),
            ));
        coordinator
            .node_outputs
            .insert("a".to_string(), serde_json::json!({"x": 1}));
        coordinator
            .node_outputs
            .insert("b".to_string(), serde_json::json!({"y": 2}));
        let (input, shape) = coordinator.compute_node_input("join_v");
        assert_eq!(shape, wf_execution_shared::context::NodeInputShape::Merged);
        assert_eq!(input, serde_json::json!({"a": {"x": 1}, "b": {"y": 2}}));
    }

    #[tokio::test]
    async fn fanin_merge_conflicts_reach_the_degradation_audit_channel() {
        let handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>> = Arc::new(HashMap::new());
        let graph = WorkflowGraphStructure {
            nodes: vec![
                node("start", "START", Value::Null),
                node("a", "VARIABLE", Value::Null),
                node("b", "VARIABLE", Value::Null),
                node(
                    "join_v",
                    "VARIABLE",
                    serde_json::json!({"merge_strategy": "merge"}),
                ),
            ],
            edges: vec![
                edge("start", "a"),
                edge("start", "b"),
                edge("a", "join_v"),
                edge("b", "join_v"),
            ],
            start_node_id: Some("start".to_string()),
            end_node_ids: vec!["join_v".to_string()],
            error_default: None,
        };
        let bus = Arc::new(wf_core::EventBus::new(32));
        let mut subscription = bus.subscribe();
        let mut exec_ctx = ExecutorContext::new(
            wf_common::generate_id(),
            wf_common::generate_id(),
            None,
            Arc::new(ToolRegistry::new()),
            options(),
        );
        exec_ctx.event_bus = Some(bus);
        let mut coordinator =
            WorkflowCoordinator::new_preprocessed(exec_ctx, graph, handlers).unwrap();
        coordinator
            .node_outputs
            .insert("a".to_string(), serde_json::json!({"x": 1}));
        coordinator
            .node_outputs
            .insert("b".to_string(), serde_json::json!({"x": 2}));

        let (input, shape) = coordinator.compute_node_input("join_v");
        assert_eq!(shape, wf_execution_shared::context::NodeInputShape::Merged);
        assert_eq!(input, serde_json::json!({"x": 2}));

        let event = subscription
            .try_recv()
            .expect("a last-wins fan-in must emit an audit event");
        assert_eq!(event.r#type, wf_types::events::EventType::NodeCustomEvent);
        let metadata = event.metadata.expect("degradation event metadata");
        assert_eq!(
            metadata.get("site").and_then(|v| v.as_str()),
            Some("fanin_merge_conflicts")
        );
        let detail = metadata
            .get("detail")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        assert!(detail.contains("join_v"), "{detail}");
        assert!(detail.contains("x"), "{detail}");
    }

    /// Fails the first `fail_times` invocations, then succeeds. Shared counter
    /// lets a test assert how many attempts the retry loop actually made.
    struct FlakyHandler {
        fail_times: u32,
        calls: Arc<AtomicU32>,
    }

    #[async_trait]
    impl NodeHandler for FlakyHandler {
        fn node_type(&self) -> StaticNodeType {
            StaticNodeType::Variable
        }

        async fn execute(
            &self,
            ctx: &mut wf_execution_shared::context::NodeExecutionContext,
        ) -> wf_execution_shared::error::ExecutionSharedResult<
            wf_execution_shared::context::NodeExecutionResult,
        > {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n < self.fail_times {
                Err(WorkflowError::OperationError(format!("transient failure {n}")).into())
            } else {
                Ok(wf_execution_shared::context::NodeExecutionResult::simple(
                    ctx.input.clone(),
                ))
            }
        }
    }

    fn retry_policy(max_retries: u32, enabled: bool) -> RetryPolicy {
        RetryPolicy {
            enabled,
            max_retries,
            base_delay_ms: 1,
            max_delay_ms: Some(2),
            backoff_multiplier: Some(2.0),
            jitter: Some(false),
        }
    }

    async fn run_with_retry(
        g: WorkflowGraphStructure,
        opts: WorkflowExecutionOptions,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
        policy: Option<RetryPolicy>,
    ) -> WorkflowResult<Value> {
        let exec_ctx = ExecutorContext::new(
            wf_common::generate_id(),
            wf_common::generate_id(),
            None,
            Arc::new(ToolRegistry::new()),
            opts,
        )
        .with_retry_policy(policy);
        let entity = WorkflowExecutionEntity::new(
            exec_ctx.execution_id.clone(),
            exec_ctx.workflow_id.clone(),
        );
        let mut coordinator = WorkflowCoordinator::new(exec_ctx, g, handlers)?.with_entity(entity);
        coordinator.execute().await
    }

    fn flaky_graph() -> WorkflowGraphStructure {
        graph(vec![
            node("start", "START", Value::Null),
            node("flaky", "VARIABLE", Value::Null),
            node("end", "END", Value::Null),
        ])
    }

    #[tokio::test]
    async fn retry_recovers_after_transient_failures() {
        let calls = Arc::new(AtomicU32::new(0));
        let handlers = base_handlers(vec![(
            StaticNodeType::Variable,
            Box::new(FlakyHandler {
                fail_times: 2,
                calls: calls.clone(),
            }) as Box<dyn NodeHandler>,
        )]);
        let result = run_with_retry(
            flaky_graph(),
            options(),
            handlers,
            Some(retry_policy(3, true)),
        )
        .await;
        assert!(result.is_ok(), "retry should recover: {result:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 3, "first attempt + 2 retries");
    }

    #[tokio::test]
    async fn retry_stops_at_max_retries() {
        let calls = Arc::new(AtomicU32::new(0));
        let handlers = base_handlers(vec![(
            StaticNodeType::Variable,
            Box::new(FlakyHandler {
                fail_times: 100,
                calls: calls.clone(),
            }) as Box<dyn NodeHandler>,
        )]);
        let result = run_with_retry(
            flaky_graph(),
            options(),
            handlers,
            Some(retry_policy(2, true)),
        )
        .await;
        assert!(result.is_err(), "exhausted retries should fail");
        assert_eq!(calls.load(Ordering::SeqCst), 3, "initial + 2 retries only");
    }

    #[tokio::test]
    async fn disabled_retry_runs_node_once() {
        let calls = Arc::new(AtomicU32::new(0));
        let handlers = base_handlers(vec![(
            StaticNodeType::Variable,
            Box::new(FlakyHandler {
                fail_times: 100,
                calls: calls.clone(),
            }) as Box<dyn NodeHandler>,
        )]);
        let result = run_with_retry(
            flaky_graph(),
            options(),
            handlers,
            Some(retry_policy(5, false)),
        )
        .await;
        assert!(result.is_err());
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "disabled policy = single shot"
        );
    }

    #[tokio::test]
    async fn absent_retry_policy_runs_node_once() {
        let calls = Arc::new(AtomicU32::new(0));
        let handlers = base_handlers(vec![(
            StaticNodeType::Variable,
            Box::new(FlakyHandler {
                fail_times: 100,
                calls: calls.clone(),
            }) as Box<dyn NodeHandler>,
        )]);
        let result = run_with_retry(flaky_graph(), options(), handlers, None).await;
        assert!(result.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1, "no policy = single shot");
    }

    struct CountingHandler {
        visits: Arc<std::sync::Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl NodeHandler for CountingHandler {
        fn node_type(&self) -> StaticNodeType {
            StaticNodeType::Variable
        }

        async fn execute(
            &self,
            ctx: &mut wf_execution_shared::context::NodeExecutionContext,
        ) -> wf_execution_shared::error::ExecutionSharedResult<
            wf_execution_shared::context::NodeExecutionResult,
        > {
            self.visits.lock().unwrap().push(ctx.node_id.clone());
            Ok(wf_execution_shared::context::NodeExecutionResult::simple(
                ctx.input.clone(),
            ))
        }
    }

    #[tokio::test]
    async fn free_cycle_revisits_up_to_budget_before_backstop() {
        let visits = Arc::new(std::sync::Mutex::new(Vec::new()));
        let handlers = base_handlers(vec![(
            StaticNodeType::Variable,
            Box::new(CountingHandler {
                visits: visits.clone(),
            }) as Box<dyn NodeHandler>,
        )]);
        let g = WorkflowGraphStructure {
            nodes: vec![
                node("start", "START", Value::Null),
                node("a", "VARIABLE", Value::Null),
                node("b", "VARIABLE", Value::Null),
            ],
            edges: vec![edge("start", "a"), edge("a", "b"), edge("b", "a")],
            start_node_id: Some("start".to_string()),
            end_node_ids: vec![],
            error_default: None,
        };
        let mut opts = options();
        opts.cycle_max_revisits_per_node = Some(2);
        opts.max_navigation_multiplier = Some(20);
        let err = run(g, opts, handlers)
            .await
            .expect_err("unbounded cycle must eventually trip the backstop");
        assert!(
            err.to_string().contains("Infinite loop detected"),
            "unexpected error: {err}"
        );
        let visits = visits.lock().unwrap().clone();
        assert_eq!(
            visits.iter().filter(|n| *n == "a").count(),
            2,
            "sender must re-execute within the revisit budget: {visits:?}"
        );
        assert_eq!(
            visits.iter().filter(|n| *n == "b").count(),
            2,
            "receiver must re-execute within the revisit budget: {visits:?}"
        );
    }

    struct HandoffHandler {
        visits: Arc<std::sync::Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl NodeHandler for HandoffHandler {
        fn node_type(&self) -> StaticNodeType {
            StaticNodeType::Variable
        }

        async fn execute(
            &self,
            ctx: &mut wf_execution_shared::context::NodeExecutionContext,
        ) -> wf_execution_shared::error::ExecutionSharedResult<
            wf_execution_shared::context::NodeExecutionResult,
        > {
            self.visits.lock().unwrap().push(ctx.node_id.clone());
            if ctx.node_id == "b" {
                let round = self
                    .visits
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|n| *n == "b")
                    .count();
                let target = if round <= 1 { "a" } else { "end" };
                return Ok(
                    wf_execution_shared::context::NodeExecutionResult::with_next_nodes(
                        ctx.input.clone(),
                        vec![target.to_string()],
                    ),
                );
            }
            Ok(wf_execution_shared::context::NodeExecutionResult::simple(
                ctx.input.clone(),
            ))
        }
    }

    #[tokio::test]
    async fn free_cycle_exits_through_handler_directed_next_node() {
        let visits = Arc::new(std::sync::Mutex::new(Vec::new()));
        let handlers = base_handlers(vec![(
            StaticNodeType::Variable,
            Box::new(HandoffHandler {
                visits: visits.clone(),
            }) as Box<dyn NodeHandler>,
        )]);
        let g = WorkflowGraphStructure {
            nodes: vec![
                node("start", "START", Value::Null),
                node("a", "VARIABLE", Value::Null),
                node("b", "VARIABLE", Value::Null),
                node("end", "END", Value::Null),
            ],
            edges: vec![
                edge("start", "a"),
                edge("a", "b"),
                edge("b", "a"),
                edge("b", "end"),
            ],
            start_node_id: Some("start".to_string()),
            end_node_ids: vec!["end".to_string()],
            error_default: None,
        };
        let result = run(g, options(), handlers).await;
        assert!(
            result.is_ok(),
            "directed cycle must exit cleanly: {result:?}"
        );
        let visits = visits.lock().unwrap().clone();
        assert_eq!(
            visits,
            vec!["a", "b", "a", "b"],
            "sender and receiver interleave before the directed exit: {visits:?}"
        );
    }

    #[tokio::test]
    async fn node_context_inherits_parent_retry_policy_for_nested_executions() {
        let policy = retry_policy(4, true);
        let exec_ctx = ExecutorContext::new(
            wf_common::generate_id(),
            wf_common::generate_id(),
            None,
            Arc::new(ToolRegistry::new()),
            options(),
        )
        .with_retry_policy(Some(policy.clone()));
        let entity = WorkflowExecutionEntity::new(
            exec_ctx.execution_id.clone(),
            exec_ctx.workflow_id.clone(),
        );
        let handlers = base_handlers(vec![]);
        let coordinator = WorkflowCoordinator::new(exec_ctx, flaky_graph(), handlers)
            .expect("coordinator builds")
            .with_entity(entity);
        let node_ctx = coordinator
            .build_node_context("flaky", &StaticNodeType::Variable)
            .await
            .expect("node context builds");
        assert_eq!(
            node_ctx.parent_retry_policy.as_ref().map(|p| p.max_retries),
            Some(4),
            "nested executions must inherit the parent retry policy"
        );
    }

    fn loop_graph_for_navigation() -> WorkflowGraphStructure {
        WorkflowGraphStructure {
            nodes: vec![
                node("start", "START", Value::Null),
                node("ls", "LOOP_START", Value::Null),
                node("body", "VARIABLE", Value::Null),
                node("le", "LOOP_END", Value::Null),
                node("end", "END", Value::Null),
            ],
            edges: vec![
                edge("start", "ls"),
                edge("ls", "body"),
                edge("body", "le"),
                edge("le", "ls"),
                edge("le", "end"),
            ],
            start_node_id: Some("start".to_string()),
            end_node_ids: vec!["end".to_string()],
            error_default: None,
        }
    }

    fn navigation_coordinator(multiplier: u32) -> WorkflowCoordinator {
        let mut opts = options();
        opts.max_navigation_multiplier = Some(multiplier);
        let exec_ctx = ExecutorContext::new(
            wf_common::generate_id(),
            wf_common::generate_id(),
            None,
            Arc::new(ToolRegistry::new()),
            opts,
        );
        WorkflowCoordinator::new(
            exec_ctx,
            loop_graph_for_navigation(),
            base_handlers(vec![(
                StaticNodeType::Variable,
                Box::new(PassthroughHandler) as Box<dyn NodeHandler>,
            )]),
        )
        .expect("coordinator builds")
    }

    #[test]
    fn navigation_scope_derives_from_loop_stack() {
        use crate::loop_state::{enter_loop, LoopState};

        // Five nodes with a multiplier of 1: the fifth visit is the last
        // one inside the budget on either counter.
        let mut outside = navigation_coordinator(1);
        for _ in 0..5 {
            outside
                .check_navigation_backstop("body")
                .expect("inside the global budget");
        }
        let err = outside
            .check_navigation_backstop("body")
            .expect_err("the sixth visit must trip the global backstop");
        assert!(
            err.to_string().contains("Infinite loop detected"),
            "empty stack counts as outside loops: {err}"
        );

        let mut inside = navigation_coordinator(1);
        enter_loop(
            &inside.ctx.variables,
            LoopState {
                loop_id: "l1".to_string(),
                iterable: Value::Null,
                current_index: 0,
                max_iterations: 10,
                iteration_count: 0,
                variable_name: None,
                imported_variables: Vec::new(),
                imported_snapshots: HashMap::new(),
                iteration_started: false,
                iteration_nodes: Vec::new(),
            },
        )
        .expect("loop state pushes");
        for _ in 0..5 {
            inside
                .check_navigation_backstop("body")
                .expect("inside the loop budget");
        }
        let err = inside
            .check_navigation_backstop("body")
            .expect_err("the sixth visit must trip the loop backstop");
        assert!(
            err.to_string().contains("Loop body exceeded"),
            "non-empty stack counts as inside the loop: {err}"
        );
    }

    #[tokio::test]
    async fn zero_multiplier_disables_navigation_backstop() {
        // A zero multiplier is the off switch: the backstop never fires
        // and the run ends through max_steps instead. The revisit budget
        // is set high so the cycle keeps re-executing: skipped nodes do
        // not advance max_steps, so an all-skip cycle would never reach it.
        struct CountingVariable {
            visits: Arc<std::sync::Mutex<u32>>,
        }
        #[async_trait]
        impl NodeHandler for CountingVariable {
            fn node_type(&self) -> StaticNodeType {
                StaticNodeType::Variable
            }
            async fn execute(
                &self,
                ctx: &mut wf_execution_shared::context::NodeExecutionContext,
            ) -> wf_execution_shared::error::ExecutionSharedResult<
                wf_execution_shared::context::NodeExecutionResult,
            > {
                *self.visits.lock().unwrap() += 1;
                Ok(wf_execution_shared::context::NodeExecutionResult::simple(
                    ctx.input.clone(),
                ))
            }
        }
        let cycle = || WorkflowGraphStructure {
            nodes: vec![
                node("start", "START", Value::Null),
                node(
                    "a",
                    "VARIABLE",
                    serde_json::json!({"variable_name": "v", "expression": "1"}),
                ),
                node(
                    "b",
                    "VARIABLE",
                    serde_json::json!({"variable_name": "v", "expression": "1"}),
                ),
                node("end", "END", serde_json::json!({})),
            ],
            edges: vec![
                edge("start", "a"),
                edge("a", "b"),
                edge("b", "a"),
                edge("b", "end"),
            ],
            start_node_id: Some("start".to_string()),
            end_node_ids: vec!["end".to_string()],
            error_default: None,
        };
        let run_with = |multiplier: u32, visits: Arc<std::sync::Mutex<u32>>| {
            let handlers = base_handlers(vec![(
                StaticNodeType::Variable,
                Box::new(CountingVariable {
                    visits: visits.clone(),
                }) as Box<dyn NodeHandler>,
            )]);
            let mut opts = options();
            opts.max_navigation_multiplier = Some(multiplier);
            opts.cycle_max_revisits_per_node = Some(100);
            // max_steps counts every executed node including START, so 11
            // steps admit exactly 10 cycle visits.
            opts.max_steps = Some(11);
            run(cycle(), opts, handlers)
        };
        let visits = Arc::new(std::sync::Mutex::new(0u32));
        let err = run_with(0, visits.clone())
            .await
            .expect_err("without the backstop the cycle runs into max_steps");
        assert!(
            err.to_string().contains("max_steps"),
            "unexpected error: {err}"
        );
        assert_eq!(*visits.lock().unwrap(), 10);
        let visits = Arc::new(std::sync::Mutex::new(0u32));
        let err = run_with(1, visits)
            .await
            .expect_err("multiplier 1 must trip on the same cycle");
        assert!(
            err.to_string().contains("Infinite loop detected"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn revisit_budget_survives_disabled_backstop() {
        // The per-node revisit budget is independent of the navigation
        // backstop: a directed free-cycle exit still converges with the
        // backstop switched off.
        let visits = Arc::new(std::sync::Mutex::new(Vec::new()));
        let handlers = base_handlers(vec![(
            StaticNodeType::Variable,
            Box::new(HandoffHandler {
                visits: visits.clone(),
            }) as Box<dyn NodeHandler>,
        )]);
        let g = WorkflowGraphStructure {
            nodes: vec![
                node("start", "START", Value::Null),
                node("a", "VARIABLE", Value::Null),
                node("b", "VARIABLE", Value::Null),
                node("end", "END", Value::Null),
            ],
            edges: vec![
                edge("start", "a"),
                edge("a", "b"),
                edge("b", "a"),
                edge("b", "end"),
            ],
            start_node_id: Some("start".to_string()),
            end_node_ids: vec!["end".to_string()],
            error_default: None,
        };
        let mut opts = options();
        opts.max_navigation_multiplier = Some(0);
        opts.cycle_max_revisits_per_node = Some(2);
        let result = run(g, opts, handlers).await;
        assert!(
            result.is_ok(),
            "directed cycle must exit cleanly without the backstop: {result:?}"
        );
        assert_eq!(
            visits.lock().unwrap().clone(),
            vec!["a", "b", "a", "b"],
            "revisit budget still bounds the handoff: {:?}",
            visits.lock().unwrap().clone()
        );
    }

    #[tokio::test]
    async fn repeat_skip_without_progress_reports_instead_of_hanging() {
        // Budget 1 with the backstop disabled: after one execution each,
        // the cycle degrades into pure skips. Skips advance neither the
        // completed count nor (with multiplier 0) the backstop, so without
        // the repeat guard this run would hang; the guard must report.
        let handlers = base_handlers(vec![(
            StaticNodeType::Variable,
            Box::new(PassthroughHandler) as Box<dyn NodeHandler>,
        )]);
        let g = WorkflowGraphStructure {
            nodes: vec![
                node("start", "START", Value::Null),
                node(
                    "a",
                    "VARIABLE",
                    serde_json::json!({"variable_name": "v", "expression": "1"}),
                ),
                node(
                    "b",
                    "VARIABLE",
                    serde_json::json!({"variable_name": "v", "expression": "1"}),
                ),
            ],
            edges: vec![edge("start", "a"), edge("a", "b"), edge("b", "a")],
            start_node_id: Some("start".to_string()),
            end_node_ids: vec![],
            error_default: None,
        };
        let mut opts = options();
        opts.max_navigation_multiplier = Some(0);
        opts.cycle_max_revisits_per_node = Some(1);
        opts.max_steps = Some(1000);
        let err = run(g, opts, handlers)
            .await
            .expect_err("pure skip cycle must be reported");
        assert!(
            err.to_string().contains("Infinite loop detected"),
            "skip cycle shares the infinite-loop error family: {err}"
        );
        assert!(
            err.to_string().contains("skipped twice"),
            "report names the no-progress cause: {err}"
        );
    }
}
