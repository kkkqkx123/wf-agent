//! Per-execution context for one synchronous trigger action set.
//!
//! In-graph only: shares the `TriggerAction` type with the event-driven
//! listener but never touches the `EventBus` async dispatch. Message nodes
//! refuse nested agent execution and cold-start actions per the support
//! matrix (no session anchor / no fresh run from inside an execution).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use dashmap::DashMap;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use wf_core::internal_signal::InternalSignalBus;
use wf_core::EventBus;
use wf_metrics::MetricsRegistry;
use wf_types::node::StaticNodeType;
use wf_types::Id;

use crate::handler::trigger::runner::ScriptRunner;
use crate::handler::NodeHandler;
use crate::registry::ScriptRegistry;
use wf_execution_shared::script_router::ScriptRouter;
use wf_tools::registry::ToolRegistry;

/// Synchronous in-node execution context for one trigger action set.
#[derive(Clone)]
pub struct TriggerContext {
    pub execution_id: Id,
    pub workflow_id: Id,
    /// Graph node whose execution owns this trigger (empty for the
    /// trigger-listener path, which runs outside any node).
    pub node_id: String,
    pub variables: Arc<DashMap<String, Value>>,
    pub event_bus: Option<Arc<EventBus>>,
    /// Typed signal bus for internal workflow/agent signals
    /// (replaces the `__`-prefixed variable protocol).
    pub signal_bus: Option<Arc<InternalSignalBus>>,
    pub handlers: Option<Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>>,
    pub tool_registry: Option<Arc<ToolRegistry>>,
    pub metrics: Option<Arc<MetricsRegistry>>,
    pub script_runner: Option<Arc<dyn ScriptRunner>>,
    pub script_registry: Option<Arc<ScriptRegistry>>,
    pub script_router: Option<Arc<ScriptRouter>>,
    /// Abort signal of the owning execution; background triggered
    /// sub-workflows race against it so a cancelled parent stops them.
    pub cancellation: Option<CancellationToken>,
    /// Optional session-level cache shared across multiple trigger actions
    /// within the same message node. Allows actions to share intermediate
    /// state without resorting to global variables.
    pub session_cache: Option<Arc<Mutex<HashMap<String, Value>>>>,
    /// The owning execution's resolved node wall-clock budget (milliseconds),
    /// inherited so a triggered sub-workflow shares the parent's single budget
    /// source instead of resetting to the engine fallback.
    pub parent_node_timeout_ms: Option<u64>,
    /// The owning execution's resolved total wall-clock budget (milliseconds);
    /// a triggered sub-workflow falls back to it when no explicit timeout is
    /// declared on the action.
    pub parent_max_execution_time_ms: Option<u64>,
    /// Hierarchy manager of the owning execution; triggered sub-workflows
    /// derive their child manager from it instead of copying ancestry.
    pub hierarchy_manager: Option<Arc<wf_core::hierarchy::ExecutionHierarchyManager>>,
    /// Checkpoint wiring inherited from the owning execution (see
    /// [`wf_execution_shared::CheckpointScope`]).
    pub checkpoint_scope: Option<wf_execution_shared::CheckpointScope>,
    pub parent_checkpoints_enabled: Option<bool>,
    /// Node retry policy inherited from the owning execution, so a triggered
    /// sub-workflow applies the same retry behavior as its parent. `None`
    /// keeps the engine's single-shot default.
    pub parent_retry_policy: Option<wf_types::execution::RetryPolicy>,
    /// Declared merge strategies inherited from the owning execution, so
    /// VARIABLE writes inside a triggered sub-workflow merge like the
    /// parent. `None` keeps the historical overwrite behavior.
    pub merge_strategies: Option<std::sync::Arc<std::collections::HashMap<String, String>>>,
    pub file_scope: wf_types::config::file_scope::ResolvedExecutionScope,
    /// Shared hook handler registry for compression signal dispatch.
    pub hook_handler_registry:
        Option<std::sync::Arc<wf_execution_shared::hooks::HookHandlerRegistry>>,
    /// Explicit compaction tuning for trigger writer emission.
    pub compaction_limits: Option<wf_types::config::limits::CompactionLimits>,
    /// Single compaction engine inherited from the owning execution.
    pub compaction_engine: Option<std::sync::Arc<dyn wf_execution_shared::CompactionEngine>>,
    /// Static hook definitions for compression dispatch.
    pub hook_definitions: Vec<wf_execution_shared::hooks::HookDefinition>,
}

impl TriggerContext {
    pub fn new(execution_id: Id, workflow_id: Id) -> Self {
        Self {
            execution_id,
            workflow_id,
            node_id: String::new(),
            variables: Arc::new(DashMap::new()),
            event_bus: None,
            signal_bus: None,
            handlers: None,
            tool_registry: None,
            metrics: None,
            script_runner: None,
            script_registry: None,
            script_router: None,
            cancellation: None,
            session_cache: None,
            parent_node_timeout_ms: None,
            parent_max_execution_time_ms: None,
            hierarchy_manager: None,
            checkpoint_scope: None,
            parent_checkpoints_enabled: None,
            parent_retry_policy: None,
            merge_strategies: None,
            file_scope: wf_types::config::file_scope::ResolvedExecutionScope::none(),
            hook_handler_registry: None,
            compaction_limits: None,
            compaction_engine: None,
            hook_definitions: Vec::new(),
        }
    }

    pub fn with_variables(mut self, variables: Arc<DashMap<String, Value>>) -> Self {
        self.variables = variables;
        self
    }

    pub fn with_event_bus(mut self, bus: Arc<EventBus>) -> Self {
        self.event_bus = Some(bus);
        self
    }

    /// Inject a typed signal bus for internal signals.
    pub fn with_signal_bus(mut self, bus: Arc<InternalSignalBus>) -> Self {
        self.signal_bus = Some(bus);
        self
    }

    pub fn with_handlers(
        mut self,
        handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
    ) -> Self {
        self.handlers = Some(handlers);
        self
    }

    pub fn with_tool_registry(mut self, registry: Arc<ToolRegistry>) -> Self {
        self.tool_registry = Some(registry);
        self
    }

    pub fn with_metrics(mut self, metrics: Arc<MetricsRegistry>) -> Self {
        self.metrics = Some(metrics);
        self
    }

    pub fn with_script_runner(mut self, runner: Arc<dyn ScriptRunner>) -> Self {
        self.script_runner = Some(runner);
        self
    }

    pub fn with_script_router(mut self, router: Arc<ScriptRouter>) -> Self {
        self.script_router = Some(router);
        self
    }

    pub fn with_script_registry(mut self, registry: Arc<ScriptRegistry>) -> Self {
        self.script_registry = Some(registry);
        self
    }

    pub fn with_cancellation(mut self, token: CancellationToken) -> Self {
        self.cancellation = Some(token);
        self
    }

    /// Attach a session-level cache shared across multiple trigger actions
    /// within the same message node. The cache is a simple key-value store
    /// scoped to the session; it is not persisted or checkpointed.
    pub fn with_session_cache(mut self, cache: Arc<Mutex<HashMap<String, Value>>>) -> Self {
        self.session_cache = Some(cache);
        self
    }

    /// Carry the owning execution's resolved budgets so a triggered
    /// sub-workflow inherits the parent's single source rather than resetting
    /// to the engine fallback.
    pub fn with_parent_timeouts(
        mut self,
        node_timeout_ms: Option<u64>,
        max_execution_time_ms: Option<u64>,
    ) -> Self {
        self.parent_node_timeout_ms = node_timeout_ms;
        self.parent_max_execution_time_ms = max_execution_time_ms;
        self
    }

    pub fn with_parent_checkpoints(mut self, enabled: Option<bool>) -> Self {
        self.parent_checkpoints_enabled = enabled;
        self
    }

    pub fn with_parent_retry_policy(
        mut self,
        policy: Option<wf_types::execution::RetryPolicy>,
    ) -> Self {
        self.parent_retry_policy = policy;
        self
    }

    /// Inherit the owning execution's declared merge strategies.
    pub fn with_merge_strategies(
        mut self,
        strategies: std::sync::Arc<std::collections::HashMap<String, String>>,
    ) -> Self {
        self.merge_strategies = Some(strategies);
        self
    }

    pub fn with_hierarchy_manager(
        mut self,
        manager: Arc<wf_core::hierarchy::ExecutionHierarchyManager>,
    ) -> Self {
        self.hierarchy_manager = Some(manager);
        self
    }

    pub fn with_checkpoint_scope(mut self, scope: wf_execution_shared::CheckpointScope) -> Self {
        self.checkpoint_scope = Some(scope);
        self
    }

    pub fn with_file_scope(
        mut self,
        scope: Option<wf_types::config::file_scope::ResolvedFileScope>,
    ) -> Self {
        self.file_scope = wf_types::config::file_scope::ResolvedExecutionScope { inner: scope };
        self
    }

    pub fn with_hook_handler_registry(
        mut self,
        registry: std::sync::Arc<wf_execution_shared::hooks::HookHandlerRegistry>,
    ) -> Self {
        self.hook_handler_registry = Some(registry);
        self
    }

    pub fn with_compaction_limits(
        mut self,
        limits: wf_types::config::limits::CompactionLimits,
    ) -> Self {
        self.compaction_limits = Some(limits);
        self
    }

    pub fn with_compaction_engine(
        mut self,
        engine: std::sync::Arc<dyn wf_execution_shared::CompactionEngine>,
    ) -> Self {
        self.compaction_engine = Some(engine);
        self
    }

    pub fn with_hook_definitions(
        mut self,
        defs: Vec<wf_execution_shared::hooks::HookDefinition>,
    ) -> Self {
        self.hook_definitions = defs;
        self
    }

    /// Require the owning execution's hierarchy manager; triggered
    /// sub-workflows cannot link ancestry without it.
    pub fn require_hierarchy_manager(
        &self,
    ) -> crate::error::WorkflowResult<Arc<wf_core::hierarchy::ExecutionHierarchyManager>> {
        self.hierarchy_manager.clone().ok_or_else(|| {
            crate::error::WorkflowError::TriggerError(
                "triggered sub-workflow requires a parent hierarchy manager".to_string(),
            )
        })
    }
}

/// Shared inputs for one trigger script execution (legacy runner or
/// routed transport).
pub(crate) struct ScriptRun<'a> {
    pub script: &'a wf_script::ScriptDefinition,
    pub script_name: &'a str,
    pub language: &'a str,
    pub parameters: Option<&'a Value>,
    pub provided: &'a HashMap<String, Value>,
    pub context_variables: &'a HashMap<String, Value>,
    pub timeout: u64,
}
