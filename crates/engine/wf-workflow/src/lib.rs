pub mod analysis;
pub mod barrier;
pub mod builder;
pub mod checkpoint;
pub mod config_parse;
pub mod coordinator;
pub mod debug;
pub mod degradation;
pub mod durable;
pub mod entity;
pub mod error;
pub mod error_analysis;
pub mod error_branch;
pub mod execution_budgets;
pub mod execution_callback;
pub mod execution_context;
pub mod executor;
pub mod export;
pub mod factory;
pub mod graph;
pub mod handler;
pub mod hook;
pub mod input_gate;
pub mod interactive_script_session;
pub mod longterm;
pub mod loop_state;
pub mod message_context;
pub mod navigation_resolve;
pub mod node_validation;
pub mod persistence;
pub mod policy_pause;
pub mod prebuilt;
pub mod preprocess;
pub mod protocol_consistency;
pub mod reference_closure;
pub mod registry;
pub mod state;
pub mod stream;
pub mod trigger;
pub mod types;
pub mod validation;
pub mod variable;

pub use analysis::{
    analyze_graph, analyze_reachability, detect_cycles, get_nodes_reaching_to, get_reachable_nodes,
    topological_sort, CycleDetectionResult, GraphAnalysis, ReachabilityResult,
    TopologicalSortResult,
};
pub use barrier::{BranchResult, FailureStrategy, ForkOutcome};
pub use builder::WorkflowGraphBuilder;
pub use checkpoint::{
    NodeCheckpointStrategy, WorkflowCheckpointIntegration, WorkflowCheckpointTiming,
};
pub use coordinator::{
    ForkBudgetPolicy, NodeCoordinator, NodeExecutionServices, ResumeWorkflowParams,
    TimeTravelHistoryEntry, TimeTravelView, WorkflowCoordinator, WorkflowExecutionParams,
    WorkflowLifecycleCoordinator,
};
pub use debug::{DebugBreakpoint, DebugBreakpointPosition, MAX_DEBUG_PATCH_BYTES};
pub use degradation::{emit_data_degradation, DATA_DEGRADED_EVENT};
pub use durable::{durable_task_graph, run_durable_task, DurableTaskRegistry};
pub use entity::WorkflowExecutionEntity;
pub use error::{WorkflowError, WorkflowResult};
pub use error_analysis::{
    analyze_workflow_error, analyze_workflow_error_pattern, workflow_error_record,
    WorkflowErrorPattern,
};
pub use execution_callback::WorkflowExecutionCallback;
pub use execution_context::{ExecutionContextRegistry, TriggerPin, WriteBackError};
pub use executor::{WorkflowExecutor, WorkflowRunRequest};
pub use export::export_graph_text;
pub use factory::WorkflowExecutionBuilder;
pub use handler::{
    agent_loop::AgentLoopHandler,
    context_processor::ContextProcessorHandler,
    embed_boundary::{EmbedEndHandler, EmbedStartHandler},
    fork_join::ForkHandler,
    fork_join::JoinHandler,
    interactive_script::InteractiveScriptHandler,
    llm::LlmHandler,
    loop_handler::LoopEndHandler,
    loop_handler::LoopStartHandler,
    message_node::{ContinueFromMessageHandler, StartFromMessageHandler},
    route::RouteHandler,
    script::ScriptHandler,
    start_end::EndHandler,
    start_end::StartHandler,
    subgraph::SubgraphHandler,
    sync::SyncHandler,
    tool_visibility::ToolVisibilityHandler,
    trigger::{TriggerContext, TriggerCoordinator},
    variable::VariableHandler,
    HandlerRegistry, NodeHandler, NodeHandlerResult,
};
pub use hook::WorkflowHookEmitter;
pub use longterm::LongTermStore;
pub use loop_state::{
    current_item, current_loop, enter_loop, exit_loop, find_loop, iterable_len, loop_condition_met,
    update_loop, LoopState, MAX_ITERATIONS_CAP,
};
pub use message_context::{
    append_context, append_context_delta, apply_message_outputs, archived_history, get_context,
    get_context_history, has_context, register_context, restore_full_history, DEFAULT_CONTEXT_ID,
};
pub use navigation_resolve::{
    first_matching_target, is_dynamic_target, node_exists, request_jump, resolve_dynamic_target,
    validate_hop,
};
pub use persistence::build_workflow_execution;
pub use policy_pause::{PolicyPausePolicy, PolicyPauseRule, MAX_POLICY_PAUSE_PATCH_BYTES};
pub use prebuilt::{
    prebuilt_agent_graph, prebuilt_agent_with_review_graph, prebuilt_dev_workflow_graph,
};
pub use reference_closure::{ReferenceClosureReport, ReferenceContext, MAX_REFERENCE_DEPTH};
pub use registry::{
    create_execution_registry, create_graph_registry, lookup_flow, lookup_graph, lookup_script,
    register_definition, register_flow, register_graph, register_script, unregister_graph,
    ScriptDefinition, ScriptRegistry, WorkflowExecutionRegistry, WorkflowGraphRegistry,
    WorkflowScriptFlowRegistry,
};
pub use state::{
    NodeExecutionRecord, WorkflowExecutionState, WorkflowExecutionStateSnapshot,
    WorkflowInterruptionStatistics,
};
pub use stream::{
    project_event, project_recent, WorkflowStreamBuffer, WorkflowStreamEvent, WorkflowStreamFilter,
    WorkflowStreamKind, WorkflowStreamSubscription,
};
pub use trigger::{
    SubworkflowRunOutput, SubworkflowRunner, TriggerActionRunner, TriggerEventListener,
    TriggerStateRecord, TriggerStateRegistry, TriggerTemplateRegistry,
};
pub use types::WorkflowExecutionParams as WorkflowExecutionParamsType;
pub use validation::{format_validation_report, GraphValidator};
pub use variable::{
    convert_variable_type, create_variable_store, evaluate_expression, ExprEvaluator,
    ExpressionError, VariableResolver, VariableStore,
};
pub use wf_types::{ValidationError, ValidationResult};

use std::collections::HashMap;
use std::sync::Arc;

use wf_llm::LlmGateway;

pub use wf_types::node::StaticNodeType;

/// Build the standard handler set. `sandbox` (shared, precompiled sandbox
/// runtime) is injected into the script handlers; `None` lets them fall back
/// to their own default runtime.
pub fn create_default_handlers(
    gateway: Arc<LlmGateway>,
    sandbox: Option<Arc<wf_sandbox::SandboxRuntime>>,
) -> Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>> {
    create_default_handlers_with(gateway, sandbox, None, None)
}

/// Like [`create_default_handlers`], additionally attaching the
/// file-checkpoint manager to the script handlers for script-change capture.
pub fn create_default_handlers_with_file_checkpoint(
    gateway: Arc<LlmGateway>,
    sandbox: Option<Arc<wf_sandbox::SandboxRuntime>>,
    file_checkpoint: Option<wf_checkpoint::FileCheckpointManager>,
) -> Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>> {
    create_default_handlers_with(gateway, sandbox, file_checkpoint, None)
}

/// Canonical constructor: the shared agent loop registry is attached to the
/// AGENT_LOOP handler so nested loops register through its capacity gate;
/// `None` runs the handler without runtime registration.
pub fn create_default_handlers_with(
    gateway: Arc<LlmGateway>,
    sandbox: Option<Arc<wf_sandbox::SandboxRuntime>>,
    file_checkpoint: Option<wf_checkpoint::FileCheckpointManager>,
    agent_loop_registry: Option<Arc<wf_agent::registry::AgentLoopRegistry>>,
) -> Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>> {
    let mut registry = HandlerRegistry::new();
    if let Some(agent_loop_registry) = agent_loop_registry {
        registry = registry.with_agent_loop_registry(agent_loop_registry);
    }
    registry.register_defaults_with_file_checkpoint(gateway, sandbox, file_checkpoint);
    registry.into_arc()
}

/// Like [`create_default_handlers_with`], additionally attaching the shared
/// ACP connection manager so ACP_AGENT nodes can delegate to external
/// agents. Without a manager the node type still exists and fails fast.
pub fn create_default_handlers_with_acp(
    gateway: Arc<LlmGateway>,
    sandbox: Option<Arc<wf_sandbox::SandboxRuntime>>,
    file_checkpoint: Option<wf_checkpoint::FileCheckpointManager>,
    agent_loop_registry: Option<Arc<wf_agent::registry::AgentLoopRegistry>>,
    acp_manager: Option<Arc<wf_acp::AcpConnectionManager>>,
) -> Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>> {
    let mut registry = HandlerRegistry::new();
    if let Some(agent_loop_registry) = agent_loop_registry {
        registry = registry.with_agent_loop_registry(agent_loop_registry);
    }
    if let Some(acp_manager) = acp_manager {
        registry = registry.with_acp_manager(acp_manager);
    }
    registry.register_defaults_with_file_checkpoint(gateway, sandbox, file_checkpoint);
    registry.into_arc()
}
