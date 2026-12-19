use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use wf_core::EventBus;
use wf_execution_shared::approval::ToolApprovalHandler;
use wf_execution_shared::context::is_internal_variable;
use wf_execution_shared::context::ExecutorContext;
use wf_execution_shared::fork::ForkRegistry;
use wf_tools::registry::ToolRegistry;
use wf_types::events::EventType;
use wf_types::node::StaticNodeType;
use wf_types::workflow_execution::{
    WorkflowEdge, WorkflowExecutionOptions, WorkflowGraphStructure,
};

use super::events::emit_fork_event;
use super::graph::extract_branch_subgraph;
use crate::barrier::BranchResult;
use crate::coordinator::WorkflowCoordinator;
use crate::entity::WorkflowExecutionEntity;
use crate::error::{WorkflowError, WorkflowResult};
use crate::handler::NodeHandler;

pub struct BranchContext {
    pub handlers: Arc<HashMap<StaticNodeType, Box<dyn NodeHandler>>>,
    pub event_bus: Option<Arc<EventBus>>,
    pub tool_registry: Option<Arc<ToolRegistry>>,
    pub resource_registries: Option<Arc<wf_resource::registry::ResourceRegistries>>,
    pub file_scope: wf_types::config::file_scope::ResolvedExecutionScope,
    pub parent_variables: Arc<dashmap::DashMap<String, Value>>,
    pub tool_approval_options: Option<wf_types::tool::approval::ToolApprovalOptions>,
    pub tool_approval_handler: Option<Arc<dyn ToolApprovalHandler>>,
    pub prompt_update_handler:
        Option<Arc<dyn wf_execution_shared::agent_prompt::PromptUpdateHandler>>,
    pub prompt_update_config: Option<wf_types::config::prompt_update::PromptUpdateConfig>,
    /// All fork registries of the parent execution (keyed by fork node id),
    /// so nested forks and SYNC nodes inside the branch resolve their forks.
    pub fork_registries: Arc<std::collections::HashMap<String, Arc<ForkRegistry>>>,
    /// The registry of the fork that launched this branch (live-variable
    /// progress sink).
    pub fork_registry: Option<Arc<ForkRegistry>>,
    /// Fork-level `message_inputs` mapping seeding the branch scope from
    /// the parent's message contexts (messages never ride the variable
    /// snapshot, so this explicit mapping is the only downlink).
    pub fork_message_inputs: Option<Value>,
    /// Declared merge strategies inherited from the parent execution, so
    /// VARIABLE writes inside the branch merge like the parent. `None`
    /// keeps the historical overwrite behavior.
    pub merge_strategies: Option<std::sync::Arc<std::collections::HashMap<String, String>>>,
    /// Data-parallel concurrency bound: `Some` caps how many branches of
    /// one dynamic fork run at once. `None` keeps the unbounded static
    /// behavior. The permit is held for the whole branch visit.
    pub semaphore: Option<Arc<Semaphore>>,
}

/// Per-branch execution inputs bundled together so the branch runners take
/// only the branch-specific values; `branch_ctx` carries the runtime
/// environment shared by every branch of the fork.
pub struct BranchRunContext {
    pub parent_execution_id: wf_types::Id,
    pub parent_manager: Arc<wf_core::hierarchy::ExecutionHierarchyManager>,
    pub checkpoint_scope: Option<wf_execution_shared::CheckpointScope>,
    pub file_scope: wf_types::config::file_scope::ResolvedExecutionScope,
    pub parent_checkpoints_enabled: Option<bool>,
    pub node_id: String,
    pub graph: Option<WorkflowGraphStructure>,
    pub join_node_id: Option<String>,
    pub branch_input: Value,
    pub cancellation: Option<CancellationToken>,
    pub child_execution_timeout: u64,
    pub branch_ctx: BranchContext,
}

/// Execute one fork branch: extract the branch subgraph from the edge
/// carrying the path label and run it up to the join node. Emits the branch
/// lifecycle events with the branch's own execution id and settles the
/// branch in the fork registry.
pub async fn run_branch(
    idx: usize,
    path: Value,
    branch_execution_id: wf_types::Id,
    ctx: BranchRunContext,
) -> BranchResult {
    let path_id = path
        .get("path_id")
        .and_then(|v| v.as_str())
        .unwrap_or("path")
        .to_string();

    // Data-parallel bound: at most `max_parallelism` branches hold a
    // permit at once. The guard lives until the branch settles, so an
    // early return still releases its slot.
    let _permit = match &ctx.branch_ctx.semaphore {
        Some(semaphore) => match semaphore.clone().acquire_owned().await {
            Ok(permit) => Some(permit),
            Err(_) => {
                return BranchResult::failure(
                    &path_id,
                    "fork concurrency limiter closed unexpectedly",
                )
            }
        },
        None => None,
    };

    emit_fork_event(
        ctx.branch_ctx.event_bus.as_ref(),
        EventType::ForkBranchStarted,
        &branch_execution_id,
        HashMap::from([
            ("branch_id".to_string(), Value::String(path_id.clone())),
            (
                "branch_index".to_string(),
                Value::Number(serde_json::Number::from(idx as u64)),
            ),
            ("node_id".to_string(), Value::String(ctx.node_id.clone())),
            (
                "parent_execution_id".to_string(),
                Value::String(ctx.parent_execution_id.to_string()),
            ),
        ]),
    );

    let event_bus = ctx.branch_ctx.event_bus.clone();
    let child_execution_timeout = ctx.child_execution_timeout;
    let fork_registry = ctx.branch_ctx.fork_registry.clone();
    let run = run_branch_inner(idx, &path, branch_execution_id.clone(), ctx);

    let result = if child_execution_timeout > 0 {
        // A slow branch fails fast instead of blocking the fork past the
        // per-branch budget.
        match tokio::time::timeout(
            std::time::Duration::from_millis(child_execution_timeout),
            run,
        )
        .await
        {
            Ok(result) => result,
            Err(_) => BranchResult::failure(
                &path_id,
                format!(
                    "fork branch '{}' exceeded child_execution_timeout ({}ms)",
                    path_id, child_execution_timeout
                ),
            )
            .with_category(wf_types::workflow::error_branch::NodeErrorCategory::TransportTimeout),
        }
    } else {
        run.await
    };

    emit_fork_event(
        event_bus.as_ref(),
        EventType::ForkBranchCompleted,
        &branch_execution_id,
        HashMap::from([
            ("branch_id".to_string(), Value::String(path_id.clone())),
            ("success".to_string(), Value::Bool(result.success)),
        ]),
    );

    // Record the settlement in the fork registry (idempotent; first
    // settlement wins). Wakes SYNC/JOIN waiters. The explicit message
    // export travels alongside the public variable snapshot because `__`
    // filtering never carries message keys.
    if let Some(registry) = &fork_registry {
        registry.settle_with_messages(
            &path_id,
            result.success,
            result.output.clone(),
            result.error_message().map(|s| s.to_string()),
            result.variables.clone(),
            result.message_contexts.clone(),
            result.message_histories.clone(),
        );
    }
    result
}

/// Extract the subgraph for a branch edge and run it up to the join node.
async fn run_branch_inner(
    idx: usize,
    path: &Value,
    branch_execution_id: wf_types::Id,
    ctx: BranchRunContext,
) -> BranchResult {
    let path_id = path
        .get("path_id")
        .and_then(|v| v.as_str())
        .unwrap_or("path")
        .to_string();
    let child_node_id = path
        .get("child_node_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    let result = match &ctx.graph {
        Some(g) => {
            let outgoing: Vec<&WorkflowEdge> = g
                .edges
                .iter()
                .filter(|e| {
                    e.source_node_id == ctx.node_id && !crate::error_branch::is_error_edge(e)
                })
                .collect();

            let branch_edge = outgoing
                .iter()
                .find(|e| e.label.as_deref() == Some(&path_id) || e.target_node_id == child_node_id)
                .or_else(|| outgoing.get(idx))
                .or_else(|| outgoing.first());

            match branch_edge {
                Some(edge) => {
                    let join_target = ctx.join_node_id.clone().unwrap_or_default();
                    let subgraph = extract_branch_subgraph(g, &ctx.node_id, edge, &join_target);

                    if subgraph.nodes.is_empty() {
                        BranchResult::success(&path_id, ctx.branch_input)
                    } else {
                        match execute_branch(
                            BranchHierarchy {
                                execution_id: branch_execution_id.clone(),
                                parent_manager: ctx.parent_manager.clone(),
                                checkpoint_scope: ctx.checkpoint_scope.clone(),
                                file_scope: ctx.file_scope.clone(),
                                parent_checkpoints_enabled: ctx.parent_checkpoints_enabled,
                                fork_node_id: ctx.node_id.clone(),
                            },
                            &path_id,
                            ctx.branch_input,
                            subgraph,
                            ctx.branch_ctx,
                            ctx.cancellation,
                        )
                        .await
                        {
                            Ok(output) => output,
                            Err(e) => BranchResult::failure(&path_id, e.to_string())
                                .with_category(crate::error_branch::classify_error(&e)),
                        }
                    }
                }
                None => BranchResult::success(&path_id, ctx.branch_input),
            }
        }
        None => BranchResult::success(&path_id, ctx.branch_input),
    };
    result
}

/// Execution-hierarchy context inherited by a fork branch from its parent.
struct BranchHierarchy {
    execution_id: wf_types::Id,
    parent_manager: Arc<wf_core::hierarchy::ExecutionHierarchyManager>,
    checkpoint_scope: Option<wf_execution_shared::CheckpointScope>,
    file_scope: wf_types::config::file_scope::ResolvedExecutionScope,
    parent_checkpoints_enabled: Option<bool>,
    fork_node_id: String,
}

async fn execute_branch(
    hierarchy: BranchHierarchy,
    branch_id: &str,
    input: Value,
    subgraph: WorkflowGraphStructure,
    branch_ctx: BranchContext,
    cancellation: Option<CancellationToken>,
) -> WorkflowResult<BranchResult> {
    let BranchHierarchy {
        execution_id,
        parent_manager,
        checkpoint_scope,
        file_scope,
        parent_checkpoints_enabled,
        fork_node_id,
    } = hierarchy;
    let workflow_id = wf_common::generate_id();

    let options = WorkflowExecutionOptions {
        policy_pause: None,
        file_scope: None,
        input: Some(input),
        max_steps: None,
        timeout: None,
        max_execution_time: None,
        enable_checkpoints: parent_checkpoints_enabled,
        node_timeout: None,
        max_pause_duration: None,
        max_navigation_multiplier: None,
        loop_max_iterations_cap: None,
        cycle_max_revisits_per_node: None,
    };

    let tool_registry = branch_ctx
        .tool_registry
        .unwrap_or_else(|| Arc::new(ToolRegistry::new()));
    let fork_path = wf_types::execution::ForkPath::new(fork_node_id.clone(), branch_id.to_string());
    let child_manager = parent_manager
        .derive_child(
            execution_id.clone(),
            wf_types::execution::ExecutionType::Workflow,
            Some(fork_path.clone()),
        )
        .map_err(|e| WorkflowError::ForkJoinError(e.to_string()))?;
    let child_depth = child_manager.depth();
    // Branches checkpoint through their own depth-adjusted integration so a
    // paused branch resumes from its own snapshot. No inherited scope (or an
    // explicit disable) leaves the branch dark, and the scope is only
    // propagated further when this branch checkpoints.
    let checkpoints_on = options.enable_checkpoints != Some(false);
    let mut exec_ctx = ExecutorContext::new(
        execution_id.clone(),
        workflow_id.clone(),
        branch_ctx.event_bus,
        tool_registry,
        options,
    )
    .with_hierarchy_manager(child_manager.clone())
    .with_file_scope(
        file_scope
            .inner
            .clone()
            .or(branch_ctx.file_scope.inner.clone()),
    );
    if checkpoints_on {
        if let Some(scope) = checkpoint_scope.as_ref() {
            exec_ctx = exec_ctx.with_checkpoint_scope(scope.clone());
        }
    }
    if let Some(ref regs) = branch_ctx.resource_registries {
        exec_ctx = exec_ctx.with_resource_registries(regs.clone());
    }
    // Branches inherit the parent's tool-level approval config.
    if branch_ctx.tool_approval_options.is_some() || branch_ctx.tool_approval_handler.is_some() {
        exec_ctx = exec_ctx.with_tool_approval(
            branch_ctx.tool_approval_options.clone(),
            branch_ctx.tool_approval_handler.clone(),
        );
    }
    // Branches inherit the parent's prompt-update handler and config.
    if branch_ctx.prompt_update_handler.is_some() || branch_ctx.prompt_update_config.is_some() {
        exec_ctx = exec_ctx.with_prompt_update_handler(branch_ctx.prompt_update_handler.clone());
        if let Some(ref config) = branch_ctx.prompt_update_config {
            exec_ctx = exec_ctx.with_prompt_update_config(config.clone());
        }
    }
    // Branches inherit the parent's fork registries so SYNC/JOIN nodes inside
    // the branch resolve their fork.
    if !branch_ctx.fork_registries.is_empty() {
        exec_ctx = exec_ctx.with_fork_registries(branch_ctx.fork_registries.clone());
    }
    // Branches inherit the parent's declared merge strategies so VARIABLE
    // writes inside the branch merge like the parent execution.
    if let Some(ref strategies) = branch_ctx.merge_strategies {
        exec_ctx = exec_ctx.with_merge_strategies(strategies.clone());
    }
    // Branches inherit a read-only snapshot of the parent variables.
    crate::handler::variable_mapping::inherit_all_variables(
        &branch_ctx.parent_variables,
        &exec_ctx.variables,
    );
    // Fork-level message inputs seed the branch scope from the parent's
    // message contexts; unlike variables, messages never ride the snapshot
    // because `__` filtering excludes them, so this explicit mapping is
    // the only message downlink. A missing required context fails the
    // branch instead of starting it message-blind.
    if let Some(ref mappings) = branch_ctx.fork_message_inputs {
        crate::message_context::seed_message_inputs(
            &branch_ctx.parent_variables,
            &exec_ctx.variables,
            mappings,
            &format!("FORK node '{fork_node_id}'"),
        )
        .map_err(crate::error::WorkflowError::ForkJoinError)?;
    }
    // The runtime-injected loop iteration cap is engine control state, so it
    // no longer rides the snapshot above: propagate it explicitly like the
    // other inherited budgets.
    if let Some(cap) = branch_ctx
        .parent_variables
        .get(crate::loop_state::LOOP_MAX_ITERATIONS_CAP_KEY)
    {
        exec_ctx.variables.insert(
            crate::loop_state::LOOP_MAX_ITERATIONS_CAP_KEY.to_string(),
            cap.clone(),
        );
    }

    let branch_variables = exec_ctx.variables.clone();

    let mut entity = WorkflowExecutionEntity::new(execution_id.clone(), workflow_id)
        .with_hierarchy_manager(child_manager);
    entity =
        entity.with_execution_type(wf_types::workflow_execution::WorkflowExecutionType::ForkJoin);

    let mut coordinator: WorkflowCoordinator =
        WorkflowCoordinator::new(exec_ctx, subgraph, branch_ctx.handlers)?.with_entity(entity);
    if checkpoints_on {
        if let Some(scope) = checkpoint_scope.as_ref() {
            coordinator = coordinator.with_checkpoint(
                crate::checkpoint::WorkflowCheckpointIntegration::from_scope(scope, child_depth),
            );
        }
    }
    // Publish the branch's public variables after every completed node so
    // SYNC nodes can read the source branch's intermediate state.
    if let Some(registry) = &branch_ctx.fork_registry {
        coordinator =
            coordinator.with_fork_branch_progress(registry.clone(), branch_id.to_string());
    }

    let run = coordinator.execute();
    let run_result = match cancellation {
        Some(token) => tokio::select! {
            result = run => result,
            _ = token.cancelled() => {
                // Parent cancellation keeps its interruption category so the
                // settled branch result is not mistaken for a business failure.
                Err(WorkflowError::NodeFailure {
                    node_id: branch_id.to_string(),
                    category: wf_types::workflow::error_branch::NodeErrorCategory::CancelledInterrupted,
                    detail: "fork branch cancelled by parent".to_string(),
                    failure_source: wf_types::workflow::error_branch::NodeFailureSource::Handler,
                })
            }
        },
        None => run.await,
    };

    match run_result {
        Ok(output) => {
            let (message_contexts, message_histories) =
                crate::message_context::snapshot_branch_messages(&branch_variables);
            Ok(BranchResult::success_with_variables(
                branch_id,
                output,
                public_variables(&branch_variables),
            )
            .with_message_contexts(message_contexts, message_histories))
        }
        Err(e) => Ok(BranchResult::failure(branch_id, e.to_string())
            .with_category(crate::error_branch::classify_error(&e))),
    }
}

/// Snapshot the branch's public variables (excluding `__`-prefixed internal
/// state such as loop stacks, message contexts and fork handovers).
fn public_variables(
    variables: &Arc<dashmap::DashMap<String, Value>>,
) -> std::collections::HashMap<String, Value> {
    variables
        .iter()
        .filter(|entry| !is_internal_variable(entry.key()))
        .map(|entry| (entry.key().clone(), entry.value().clone()))
        .collect()
}
