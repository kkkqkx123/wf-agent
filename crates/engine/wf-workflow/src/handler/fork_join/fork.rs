use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use futures::FutureExt;
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use wf_config::processor::node_config::{DEFAULT_MAX_FORK_PARALLELISM, MAX_DYNAMIC_FORK_ITEMS};
use wf_core::EventBus;
use wf_execution_shared::context::{NodeExecutionContext, NodeExecutionResult};
use wf_types::events::EventType;
use wf_types::node::StaticNodeType;
use wf_types::workflow_execution::WorkflowGraphStructure;

use super::branch::{run_branch, BranchContext, BranchRunContext};
use super::events::emit_fork_event;
use super::graph::find_join_node;
use crate::barrier::{BranchResult, FailureStrategy, ForkOutcome};
use crate::error::{WorkflowError, WorkflowResult};
use crate::handler::resolve_handler_registry;
use crate::handler::NodeHandler;

struct ForkConfig {
    paths: Vec<Value>,
    failure_strategy: FailureStrategy,
    fork_strategy: String,
    child_execution_timeout: u64,
    total_branch_timeout: u64,
    wait_for_completion: bool,
    message_inputs: Option<Value>,
    dynamic: Option<DynamicForkConfig>,
}

/// Data-parallel fan-out: one template branch instantiated per array item.
/// Limits are explicit and validated; the runtime re-checks them because
/// configs can arrive without passing validation.
struct DynamicForkConfig {
    items_expr: String,
    max_items: u64,
    max_parallelism: u64,
    item_key: String,
    index_key: String,
}

/// Internal variable recording the enumerated item count of a dynamic fork,
/// so a resume that re-enumerates a different count fails explicitly
/// instead of silently re-running a different fan-out.
fn dynamic_item_count_key(fork_node_id: &str) -> String {
    format!("__fork_item_count_{fork_node_id}")
}

/// Branch identifier for the item at `idx`. The numeric suffix is the
/// gather order; the JOIN sorts by it to restore index order.
pub(crate) fn dynamic_branch_id(idx: usize) -> String {
    format!("item-{idx}")
}

/// One enumerated branch (synthetic path plus execution id) with the
/// per-branch inputs in the same order.
type DynamicBranches = (Vec<(Value, wf_types::Id)>, Vec<Value>);

fn parse_fork_config(ctx: &NodeExecutionContext) -> WorkflowResult<ForkConfig> {
    let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
    let dynamic_mode = config
        .get("fork_mode")
        .and_then(|v| v.as_str())
        .is_some_and(|m| m == "dynamic");

    let dynamic = if dynamic_mode {
        Some(parse_dynamic_fork_config(&ctx.node_id, config)?)
    } else {
        if config.get("items").is_some() {
            return Err(WorkflowError::ForkJoinError(format!(
                "FORK node '{}' sets items without fork_mode \"dynamic\"",
                ctx.node_id
            )));
        }
        None
    };

    let paths = config
        .get("fork_paths")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default();

    if dynamic.is_none() && paths.is_empty() {
        return Err(WorkflowError::ForkJoinError(
            "No fork_paths defined for fork node".to_string(),
        ));
    }

    let failure_strategy = config
        .get("failure_strategy")
        .and_then(|s| s.as_str())
        .and_then(|s| match s {
            "fail_fast" => Some(FailureStrategy::FailFast),
            "continue_on_error" => Some(FailureStrategy::ContinueOnError),
            "fail_on_threshold" => {
                let threshold = config
                    .get("failure_threshold")
                    .and_then(|t| t.as_f64())
                    .unwrap_or(0.5);
                Some(FailureStrategy::FailOnThreshold { threshold })
            }
            _ => None,
        })
        .unwrap_or(FailureStrategy::FailFast);

    let fork_strategy = config
        .get("fork_strategy")
        .and_then(|s| s.as_str())
        .unwrap_or("parallel")
        .to_string();

    // Branch-level timeouts (`childExecutionTimeout`
    // and `totalBranchTimeout` fields). A positive `child_execution_timeout`
    // bounds each branch individually; a positive `total_branch_timeout`
    // bounds the whole fork.
    let child_execution_timeout = config
        .get("child_execution_timeout")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let total_branch_timeout = config
        .get("total_branch_timeout")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    // Whether the fork handler waits for every branch to settle before
    // returning (blocking, default). `false` launches the branches and
    // returns immediately; the JOIN node then waits via the fork
    // registry. In non-blocking mode `total_branch_timeout` no longer
    // applies at the fork (the handler has returned) — the JOIN timeout
    // bounds the wait instead.
    let wait_for_completion = config
        .get("wait_for_completion")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    // Fork-level message downlink (`message_inputs` mapping): the only way
    // a branch scope starts with the parent's message contexts, since the
    // variable snapshot never carries them.
    let message_inputs = config.get("message_inputs").cloned();

    fn parse_dynamic_fork_config(
        node_id: &str,
        config: &Value,
    ) -> WorkflowResult<DynamicForkConfig> {
        let items_expr = config
            .get("items")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                WorkflowError::ForkJoinError(format!(
                    "FORK node '{node_id}' in dynamic mode requires a non-empty items expression"
                ))
            })?;
        if config
            .get("fork_paths")
            .and_then(|v| v.as_array())
            .is_some_and(|arr| !arr.is_empty())
        {
            return Err(WorkflowError::ForkJoinError(format!(
                "FORK node '{node_id}' mixes fork_paths with dynamic mode; static branches and data-parallel items are mutually exclusive"
            )));
        }
        let max_items = match config.get("max_items").filter(|v| !v.is_null()) {
            None => MAX_DYNAMIC_FORK_ITEMS,
            Some(value) => match value.as_u64() {
                Some(n) if (1..=MAX_DYNAMIC_FORK_ITEMS).contains(&n) => n,
                _ => {
                    return Err(WorkflowError::ForkJoinError(format!(
                        "FORK node '{node_id}' max_items must be an integer between 1 and {MAX_DYNAMIC_FORK_ITEMS}"
                    )))
                }
            },
        };
        let max_parallelism = match config.get("max_parallelism").filter(|v| !v.is_null()) {
            None => DEFAULT_MAX_FORK_PARALLELISM,
            Some(value) => match value.as_u64() {
                Some(n) if (1..=MAX_DYNAMIC_FORK_ITEMS).contains(&n) => n,
                _ => {
                    return Err(WorkflowError::ForkJoinError(format!(
                        "FORK node '{node_id}' max_parallelism must be an integer between 1 and {MAX_DYNAMIC_FORK_ITEMS}"
                    )))
                }
            },
        };
        let item_key = config
            .get("item_key")
            .and_then(|v| v.as_str())
            .unwrap_or("item")
            .to_string();
        let index_key = config
            .get("index_key")
            .and_then(|v| v.as_str())
            .unwrap_or("index")
            .to_string();
        if item_key == index_key {
            return Err(WorkflowError::ForkJoinError(format!(
                "FORK node '{node_id}' item_key and index_key must differ"
            )));
        }
        Ok(DynamicForkConfig {
            items_expr: items_expr.to_string(),
            max_items,
            max_parallelism,
            item_key,
            index_key,
        })
    }

    Ok(ForkConfig {
        paths,
        failure_strategy,
        fork_strategy,
        child_execution_timeout,
        total_branch_timeout,
        wait_for_completion,
        message_inputs,
        dynamic,
    })
}

struct ForkRuntime {
    graph: Option<WorkflowGraphStructure>,
    join_node_id: Option<String>,
    event_bus: Option<Arc<EventBus>>,
    branch_inputs: Vec<Value>,
    cancellation: Option<CancellationToken>,
    fork_registry: Option<Arc<wf_execution_shared::fork::ForkRegistry>>,
    branch_ctx: BranchContext,
    execution_id: wf_types::Id,
    parent_manager: Arc<wf_core::hierarchy::ExecutionHierarchyManager>,
    checkpoint_scope: Option<wf_execution_shared::CheckpointScope>,
    file_scope: wf_types::config::file_scope::ResolvedExecutionScope,
    parent_checkpoints_enabled: Option<bool>,
    node_id: String,
}

impl ForkRuntime {
    fn branch_run_context(&self, idx: usize, child_execution_timeout: u64) -> BranchRunContext {
        BranchRunContext {
            parent_execution_id: self.execution_id.clone(),
            parent_manager: self.parent_manager.clone(),
            checkpoint_scope: self.checkpoint_scope.clone(),
            file_scope: self.file_scope.clone(),
            parent_checkpoints_enabled: self.parent_checkpoints_enabled,
            node_id: self.node_id.clone(),
            graph: self.graph.clone(),
            join_node_id: self.join_node_id.clone(),
            branch_input: self.branch_inputs.get(idx).cloned().unwrap_or(Value::Null),
            cancellation: self.cancellation.clone(),
            child_execution_timeout,
            branch_ctx: BranchContext {
                handlers: self.branch_ctx.handlers.clone(),
                event_bus: self.branch_ctx.event_bus.clone(),
                tool_registry: self.branch_ctx.tool_registry.clone(),
                resource_registries: self.branch_ctx.resource_registries.clone(),
                file_scope: self.branch_ctx.file_scope.clone(),
                parent_variables: self.branch_ctx.parent_variables.clone(),
                tool_approval_options: self.branch_ctx.tool_approval_options.clone(),
                tool_approval_handler: self.branch_ctx.tool_approval_handler.clone(),
                prompt_update_handler: self.branch_ctx.prompt_update_handler.clone(),
                prompt_update_config: self.branch_ctx.prompt_update_config.clone(),
                fork_registries: self.branch_ctx.fork_registries.clone(),
                fork_registry: self.branch_ctx.fork_registry.clone(),
                fork_message_inputs: self.branch_ctx.fork_message_inputs.clone(),
                merge_strategies: self.branch_ctx.merge_strategies.clone(),
                semaphore: self.branch_ctx.semaphore.clone(),
            },
        }
    }
}

/// Extract the branch identifier carried by a fork path entry.
fn path_id_of(path: &Value) -> String {
    path.get("path_id")
        .and_then(|v| v.as_str())
        .unwrap_or("path")
        .to_string()
}

/// Append a cancelled failure for every branch without a result so the
/// result set stays one-per-branch after an early abort. The registry
/// records for those branches must already be settled or cancelled by
/// the caller; JOIN waits treat them as settled failures.
fn fill_missing_results(
    branches: &[(Value, wf_types::Id)],
    results: &mut Vec<BranchResult>,
    detail: &str,
) {
    use std::collections::HashSet;
    let present: HashSet<String> = results.iter().map(|r| r.branch_id.clone()).collect();
    for (path, _) in branches {
        let id = path_id_of(path);
        if !present.contains(&id) {
            results.push(BranchResult::failure(&id, detail).with_category(
                wf_types::workflow::error_branch::NodeErrorCategory::CancelledInterrupted,
            ));
        }
    }
}

async fn run_serial(
    branches: &[(Value, wf_types::Id)],
    runtime: &ForkRuntime,
    child_execution_timeout: u64,
    failure_strategy: &FailureStrategy,
) -> Vec<BranchResult> {
    let mut results = Vec::new();
    let fail_fast = matches!(failure_strategy, FailureStrategy::FailFast);
    for (idx, (path, branch_execution_id)) in branches.iter().enumerate() {
        results.push(
            run_branch(
                idx,
                path.clone(),
                branch_execution_id.clone(),
                runtime.branch_run_context(idx, child_execution_timeout),
            )
            .await,
        );
        if runtime
            .cancellation
            .as_ref()
            .is_some_and(|t| t.is_cancelled())
        {
            break;
        }
        if fail_fast && results.last().is_some_and(|r| !r.success) {
            // FailFast stops launching further branches. The skipped
            // branches never settle on their own, so cancel their
            // pre-registered records (a JOIN waiter must not hang) and
            // keep one result per branch.
            for (skipped_path, _) in &branches[idx + 1..] {
                let skipped_id = path_id_of(skipped_path);
                if let Some(registry) = &runtime.fork_registry {
                    registry.cancel(&skipped_id);
                }
                results.push(
                    BranchResult::failure(&skipped_id, "fork branch skipped after fail_fast")
                        .with_category(
                        wf_types::workflow::error_branch::NodeErrorCategory::CancelledInterrupted,
                    ),
                );
            }
            break;
        }
    }
    results
}

fn spawn_non_blocking(
    branches: &[(Value, wf_types::Id)],
    runtime: &ForkRuntime,
    child_execution_timeout: u64,
) {
    for (idx, (path, branch_execution_id)) in branches.iter().enumerate() {
        let path = path.clone();
        let branch_execution_id = branch_execution_id.clone();
        let path_id = path
            .get("path_id")
            .and_then(|v| v.as_str())
            .unwrap_or("path")
            .to_string();
        let run_ctx = runtime.branch_run_context(idx, child_execution_timeout);
        let log_id = path_id.clone();
        // Settle a panicking branch into the registry so a JOIN waiting on
        // this fork sees a typed failure instead of a transport timeout.
        let panic_registry = runtime.fork_registry.clone();
        let handle = tokio::spawn(async move {
            // Panic isolation for the fire-and-forget path: a panicking
            // branch must still settle as a failure instead of staying
            // Running in the registry. Mirrors the joined-path guard in
            // `run_parallel`.
            let outcome = std::panic::AssertUnwindSafe(async {
                run_branch(idx, path, branch_execution_id, run_ctx).await
            })
            .catch_unwind()
            .await;
            let result = match outcome {
                Ok(result) => result,
                Err(payload) => {
                    let message = payload
                        .downcast_ref::<&str>()
                        .map(|s| (*s).to_string())
                        .or_else(|| payload.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "unknown panic payload".to_string());
                    tracing::error!(branch = %log_id, "fork branch panicked");
                    BranchResult::failure(&log_id, format!("fork branch panicked: {message}"))
                }
            };
            if !result.success {
                tracing::warn!(
                    branch = %log_id,
                    error = ?result.failure,
                    "fire-and-forget fork branch ended with failure"
                );
            }
            if let Some(registry) = &panic_registry {
                let error = result.failure.as_ref().map(|f| f.detail.clone());
                registry.settle(&log_id, result.success, result.output.clone(), error, None);
            }
        });
        if let Some(registry) = &runtime.fork_registry {
            registry.register_handle(&path_id, handle);
        }
    }
}

async fn run_parallel(
    branches: &[(Value, wf_types::Id)],
    runtime: &ForkRuntime,
    child_execution_timeout: u64,
    total_branch_timeout: u64,
    failure_strategy: &FailureStrategy,
) -> Vec<BranchResult> {
    let fail_fast = matches!(failure_strategy, FailureStrategy::FailFast);
    let mut set = tokio::task::JoinSet::new();
    for (idx, (path, branch_execution_id)) in branches.iter().enumerate() {
        set.spawn(run_branch(
            idx,
            path.clone(),
            branch_execution_id.clone(),
            runtime.branch_run_context(idx, child_execution_timeout),
        ));
    }
    let mut results = Vec::with_capacity(branches.len());
    // Detail for branches that never produced a result after an early
    // abort; kept one-per-abort-cause so the published result set stays
    // one-per-branch.
    let mut abort_detail: Option<&str> = None;
    let total_deadline = (total_branch_timeout > 0).then(|| {
        std::time::Instant::now() + std::time::Duration::from_millis(total_branch_timeout)
    });
    loop {
        let joined = match total_deadline {
            Some(deadline) => {
                let sleep = tokio::time::sleep_until(deadline.into());
                tokio::pin!(sleep);
                tokio::select! {
                    joined = set.join_next(), if !set.is_empty() => joined,
                    _ = &mut sleep => {
                        // The whole fork exceeded `total_branch_timeout`;
                        // abort in-flight branches and settle.
                        tracing::warn!(
                            "fork exceeded total_branch_timeout ({}ms), aborting branches",
                            total_branch_timeout
                        );
                        set.abort_all();
                        abort_detail = Some("fork branch aborted after total_branch_timeout");
                        break;
                    }
                }
            }
            None => set.join_next().await,
        };
        let Some(joined) = joined else {
            break;
        };
        if runtime
            .cancellation
            .as_ref()
            .is_some_and(|t| t.is_cancelled())
        {
            // The parent was cancelled: abort the remaining in-flight
            // branches instead of letting them run to completion.
            set.abort_all();
            abort_detail = Some("fork branch cancelled by parent");
            break;
        }
        match joined {
            Ok(result) => {
                let failed = !result.success;
                results.push(result);
                if fail_fast && failed {
                    // FailFast aborts the still-running siblings instead
                    // of waiting for every branch to settle.
                    set.abort_all();
                    abort_detail = Some("fork branch aborted after fail_fast");
                    break;
                }
            }
            Err(e) => {
                // A panicking branch must surface as a failure, not be
                // silently dropped (JoinError carries no payload).
                results.push(BranchResult::failure(
                    "branch",
                    format!("fork branch panicked: {e}"),
                ));
            }
        }
    }
    if let Some(detail) = abort_detail {
        // Aborted tasks never settle on their own: mark their registry
        // records cancelled so JOIN waiters wake, and keep the published
        // result set one-per-branch.
        if let Some(registry) = &runtime.fork_registry {
            registry.abort_all();
        }
        fill_missing_results(branches, &mut results, detail);
    }
    results
}

/// Enumerate data-parallel branches: evaluate the items expression,
/// enforce the caps and the resume determinism guard, resolve the single
/// template edge, and build one synthetic path plus one per-item input per
/// array element. An empty array is a valid vacuous fan-out.
fn enumerate_dynamic_branches(
    ctx: &mut NodeExecutionContext,
    node_id: &str,
    graph: &Option<WorkflowGraphStructure>,
    dynamic: &DynamicForkConfig,
) -> WorkflowResult<DynamicBranches> {
    let system = ctx.system_context();
    let items =
        crate::variable::evaluate_expression(&dynamic.items_expr, &ctx.variables, Some(&system))
            .map_err(|e| {
                WorkflowError::ForkJoinError(format!(
                    "FORK node '{node_id}' failed to evaluate items expression '{}': {e}",
                    dynamic.items_expr
                ))
            })?;
    let items = items.as_array().ok_or_else(|| {
        WorkflowError::ForkJoinError(format!(
            "FORK node '{node_id}' items expression must resolve to an array"
        ))
    })?;
    if items.len() as u64 > dynamic.max_items {
        return Err(WorkflowError::ForkJoinError(format!(
            "FORK node '{node_id}' items count {} exceeds max_items {}",
            items.len(),
            dynamic.max_items
        )));
    }
    // Resume determinism: the fan-out must re-enumerate the same count.
    // A changed count means the items expression is not stable across
    // resume, and re-running a different fan-out would corrupt the gather.
    let count_key = dynamic_item_count_key(node_id);
    if let Some(previous) = ctx.get_variable(&count_key).and_then(|v| v.as_u64()) {
        if previous != items.len() as u64 {
            return Err(WorkflowError::ForkJoinError(format!(
                "FORK node '{node_id}' items count changed across resume (was {previous}, now {}); the items expression must be deterministic",
                items.len()
            )));
        }
    } else {
        ctx.set_internal_variable(
            count_key,
            Value::Number(serde_json::Number::from(items.len() as u64)),
        );
    }
    let graph = graph.as_ref().ok_or_else(|| {
        WorkflowError::ForkJoinError(format!(
            "FORK node '{node_id}' in dynamic mode requires the graph structure to resolve the template edge"
        ))
    })?;
    let mut template_targets = graph
        .edges
        .iter()
        .filter(|e| e.source_node_id == node_id && !crate::error_branch::is_error_edge(e))
        .map(|e| e.target_node_id.clone());
    let template_target = template_targets.next().ok_or_else(|| {
        WorkflowError::ForkJoinError(format!(
            "FORK node '{node_id}' in dynamic mode has no branch edge; data-parallel fan-out requires exactly one template edge"
        ))
    })?;
    if template_targets.next().is_some() {
        return Err(WorkflowError::ForkJoinError(format!(
            "FORK node '{node_id}' in dynamic mode has multiple branch edges; data-parallel fan-out requires exactly one template edge"
        )));
    }
    let mut branches = Vec::with_capacity(items.len());
    let mut inputs = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        branches.push((
            serde_json::json!({
                "path_id": dynamic_branch_id(idx),
                "child_node_id": template_target,
            }),
            wf_common::generate_id(),
        ));
        let mut input = serde_json::Map::with_capacity(2);
        input.insert(dynamic.item_key.clone(), item.clone());
        input.insert(
            dynamic.index_key.clone(),
            Value::Number(serde_json::Number::from(idx as u64)),
        );
        inputs.push(Value::Object(input));
    }
    Ok((branches, inputs))
}

pub struct ForkHandler;

#[async_trait]
impl NodeHandler for ForkHandler {
    fn node_type(&self) -> StaticNodeType {
        StaticNodeType::Fork
    }

    async fn execute(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
        self.execute_inner(ctx).await.map_err(Into::into)
    }
}

impl ForkHandler {
    async fn execute_inner(
        &self,
        ctx: &mut NodeExecutionContext,
    ) -> WorkflowResult<NodeExecutionResult> {
        let cfg = parse_fork_config(ctx)?;

        let event_bus = ctx.event_bus.clone();
        let execution_id = ctx.execution_id.clone();
        let node_id = ctx.node_id.clone();

        let graph: Option<WorkflowGraphStructure> =
            ctx.graph_structure.as_ref().map(|g| (**g).clone());

        let handlers = resolve_handler_registry(ctx)?;
        // The JOIN node is derived structurally: the earliest JOIN-type
        // node all branch edges converge to (no config string matching).
        let join_node_id = graph.as_ref().and_then(|g| find_join_node(g, &node_id));

        // Branch enumeration: static paths pass through untouched;
        // dynamic mode evaluates the items expression and instantiates the
        // single template edge once per item, with a per-item input.
        let branch_inputs: Vec<Value>;
        let branches: Vec<(Value, wf_types::Id)>;
        let dynamic_count: Option<usize>;
        if let Some(dynamic) = &cfg.dynamic {
            let (enumerated, inputs) = enumerate_dynamic_branches(ctx, &node_id, &graph, dynamic)?;
            branch_inputs = inputs;
            branches = enumerated;
            dynamic_count = Some(branches.len());
        } else {
            // Pre-generate a branch execution id per path so the branch events
            // and the fork registry carry the branch's own identity.
            branches = cfg
                .paths
                .iter()
                .map(|p| (p.clone(), wf_common::generate_id()))
                .collect();
            branch_inputs = std::iter::repeat_n(ctx.input.clone(), branches.len()).collect();
            dynamic_count = None;
        }

        emit_fork_event(
            event_bus.as_ref(),
            EventType::ForkStarted,
            &execution_id,
            HashMap::from([
                (
                    wf_execution_shared::context::node_metadata::BRANCH_COUNT.to_string(),
                    Value::Number(serde_json::Number::from(branches.len() as u64)),
                ),
                ("node_id".to_string(), Value::String(node_id.clone())),
            ]),
        );

        let registry = ctx.fork_registries.get(&node_id).cloned();
        if let Some(registry) = &registry {
            for (path, execution_id) in &branches {
                let path_id = path
                    .get("path_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("path");
                registry.register(path_id, execution_id.clone());
            }
        }

        if let Some(parent_manager) = ctx.hierarchy_manager.clone() {
            for (path, branch_id) in &branches {
                let path_id = path
                    .get("path_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("path");
                parent_manager.register_child_ref(wf_core::ChildExecutionReference {
                    child_type: wf_types::execution::ExecutionType::Workflow,
                    child_id: branch_id.clone(),
                    created_at: wf_common::now(),
                    fork_path: Some(wf_types::execution::ForkPath::new(
                        node_id.clone(),
                        path_id.to_string(),
                    )),
                });
            }
        } else {
            return Err(crate::error::WorkflowError::ForkJoinError(
                "fork requires a parent hierarchy manager".to_string(),
            ));
        }

        // Data-parallel concurrency bound; static mode stays unbounded.
        let semaphore = cfg
            .dynamic
            .as_ref()
            .map(|dynamic| Arc::new(Semaphore::new(dynamic.max_parallelism.max(1) as usize)));

        let runtime = ForkRuntime {
            graph,
            join_node_id: join_node_id.clone(),
            event_bus: event_bus.clone(),
            branch_inputs,
            cancellation: ctx.cancellation.clone(),
            fork_registry: registry.clone(),
            branch_ctx: BranchContext {
                handlers,
                event_bus,
                tool_registry: ctx.tool_registry.clone(),
                resource_registries: ctx.resource_registries.clone(),
                file_scope: ctx.file_scope.clone(),
                parent_variables: ctx.variables.clone(),
                tool_approval_options: ctx.tool_approval_options.clone(),
                tool_approval_handler: ctx.tool_approval_handler.clone(),
                prompt_update_handler: ctx.prompt_update_handler.clone(),
                prompt_update_config: ctx.prompt_update_config.clone(),
                fork_registries: ctx.fork_registries.clone(),
                fork_registry: registry,
                fork_message_inputs: cfg.message_inputs.clone(),
                merge_strategies: ctx.merge_strategies.clone(),
                semaphore,
            },
            execution_id: execution_id.clone(),
            parent_manager: ctx.hierarchy_manager.clone().ok_or_else(|| {
                crate::error::WorkflowError::ForkJoinError(
                    "fork requires a parent hierarchy manager".to_string(),
                )
            })?,
            checkpoint_scope: ctx.checkpoint_scope.clone(),
            file_scope: ctx.file_scope.clone(),
            parent_checkpoints_enabled: ctx.parent_checkpoints_enabled,
            node_id: node_id.clone(),
        };

        let mut results: Vec<BranchResult> = if cfg.fork_strategy == "serial" {
            run_serial(
                &branches,
                &runtime,
                cfg.child_execution_timeout,
                &cfg.failure_strategy,
            )
            .await
        } else if !cfg.wait_for_completion {
            // Non-blocking fork: spawn every branch, keep the task handles
            // in the registry (so the parent can abort them on cancellation)
            // and return immediately. The JOIN node waits for the branches
            // through the same registry.
            if cfg.total_branch_timeout > 0 {
                // The fork-level total budget never applies here (the
                // handler has returned); the JOIN timeout bounds the wait
                // instead. Warn so the ignored knob is not misconfigured
                // silently.
                tracing::warn!(
                    "fork '{}' ignores total_branch_timeout ({}ms) in non-blocking mode; the JOIN timeout bounds the wait instead",
                    node_id,
                    cfg.total_branch_timeout
                );
            }
            spawn_non_blocking(&branches, &runtime, cfg.child_execution_timeout);
            Vec::new()
        } else {
            run_parallel(
                &branches,
                &runtime,
                cfg.child_execution_timeout,
                cfg.total_branch_timeout,
                &cfg.failure_strategy,
            )
            .await
        };

        // Dynamic gather order: parallel completion is arrival-ordered, so
        // re-sort by item index before publishing. Static order is the
        // declaration order and stays untouched.
        if dynamic_count.is_some() {
            results.sort_by_key(|r| super::graph::item_branch_index(&r.branch_id));
        }

        // A non-blocking fork settles nothing itself: branches live on in
        // the fork registry, so reporting `Succeeded` for the empty result
        // set would mislead. `Detached` keeps the handover honest; the JOIN
        // still aggregates through the registry.
        let blocking = cfg.fork_strategy == "serial" || cfg.wait_for_completion;
        let outcome = if blocking {
            cfg.failure_strategy.evaluate(&results)
        } else {
            ForkOutcome::Detached
        };

        emit_fork_event(
            runtime.event_bus.as_ref(),
            EventType::ForkCompleted,
            &execution_id,
            HashMap::from([
                (
                    wf_execution_shared::context::node_metadata::BRANCH_COUNT.to_string(),
                    Value::Number(serde_json::Number::from(branches.len() as u64)),
                ),
                (
                    wf_execution_shared::context::node_metadata::SUCCESS_COUNT.to_string(),
                    Value::Number(serde_json::Number::from(
                        results.iter().filter(|r| r.success).count() as u64,
                    )),
                ),
                (
                    wf_execution_shared::context::node_metadata::OUTCOME.to_string(),
                    Value::String(format!("{:?}", outcome)),
                ),
            ]),
        );

        let mut metadata = HashMap::new();
        {
            use wf_execution_shared::context::node_metadata as keys;
            metadata.insert(
                keys::BRANCH_COUNT.to_string(),
                Value::Number(serde_json::Number::from(branches.len() as u64)),
            );
            metadata.insert(
                keys::SUCCESS_COUNT.to_string(),
                Value::Number(serde_json::Number::from(
                    results.iter().filter(|r| r.success).count() as u64,
                )),
            );
            metadata.insert(
                keys::OUTCOME.to_string(),
                Value::String(format!("{:?}", outcome)),
            );
            if let Some(count) = dynamic_count {
                metadata.insert("mode".to_string(), Value::String("dynamic".to_string()));
                metadata.insert(
                    "item_count".to_string(),
                    Value::Number(serde_json::Number::from(count as u64)),
                );
            }
        }

        if outcome == ForkOutcome::Failed {
            let failures: Vec<String> = results
                .iter()
                .filter(|r| !r.success)
                .map(|r| {
                    format!(
                        "{}[{}]: {}",
                        r.branch_id,
                        r.error_category()
                            .map(|c| c.as_str())
                            .unwrap_or("business_failure"),
                        r.error_message().unwrap_or_default(),
                    )
                })
                .collect();
            return Err(WorkflowError::ForkJoinError(format!(
                "fork '{}' failed: {}",
                node_id,
                failures.join("; "),
            )));
        }

        let mut next_nodes: Vec<String> = Vec::new();
        if let Some(target) = &join_node_id {
            next_nodes.push(target.clone());
        }

        let outputs: Vec<Value> = results
            .iter()
            .map(|r| {
                serde_json::json!({
                    "branch_id": r.branch_id,
                    "output": r.output,
                    "success": r.success,
                })
            })
            .collect();

        let output = serde_json::json!({
            "results": results,
            "outputs": outputs,
            "outcome": format!("{:?}", outcome),
        });

        // Hand the branch results to the JOIN over a shared variable keyed by
        // the fork node id (see `super::fork_output_key`). The JOIN (in the
        // parent coordinator) reads it to aggregate branch outputs; branches
        // run in child coordinators whose node outputs never reach the
        // parent graph.
        ctx.set_internal_variable(super::fork_output_key(&node_id), output.clone());

        Ok(NodeExecutionResult {
            output,
            next_node_ids: next_nodes,
            metadata,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_execution_shared::context::NodeExecutionContext;

    /// Template stand-in: doubles the scattered item under an index key and
    /// sleeps inversely to the index, so parallel completion arrives in
    /// reverse order and only an index sort restores the gather order.
    struct ReverseSleepScript;

    #[async_trait]
    impl NodeHandler for ReverseSleepScript {
        fn node_type(&self) -> StaticNodeType {
            StaticNodeType::Script
        }

        async fn execute(
            &self,
            ctx: &mut NodeExecutionContext,
        ) -> wf_execution_shared::error::ExecutionSharedResult<NodeExecutionResult> {
            let idx = ctx
                .input
                .get("index")
                .and_then(|v| v.as_u64())
                .unwrap_or(99);
            let item = ctx.input.get("item").and_then(|v| v.as_i64()).unwrap_or(0);
            let delay = (2u64.saturating_sub(idx.min(2))) * 30;
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            let mut output = serde_json::Map::with_capacity(2);
            output.insert("idx".to_string(), Value::from(idx));
            output.insert("v".to_string(), Value::from(item * 2));
            Ok(NodeExecutionResult::simple(Value::Object(output)))
        }
    }

    fn dynamic_graph() -> WorkflowGraphStructure {
        use wf_types::workflow::EdgeType;
        use wf_types::workflow_execution::{WorkflowEdge, WorkflowNode};
        fn node(id: &str, node_type: &str, inner: Value) -> WorkflowNode {
            WorkflowNode {
                id: id.to_string(),
                name: None,
                node_type: node_type.to_string(),
                inner,
            }
        }
        fn edge(source: &str, target: &str) -> WorkflowEdge {
            WorkflowEdge {
                id: format!("{source}-{target}"),
                source_node_id: source.to_string(),
                target_node_id: target.to_string(),
                r#type: EdgeType::Default,
                condition: None,
                label: None,
                description: None,
                error_route: None,
            }
        }
        WorkflowGraphStructure {
            nodes: vec![
                node(
                    "fork",
                    "FORK",
                    serde_json::json!({"fork_mode": "dynamic", "items": "${docs}"}),
                ),
                node("tmpl", "SCRIPT", serde_json::json!({})),
                node("join", "JOIN", serde_json::json!({"fork_id": "fork"})),
            ],
            edges: vec![edge("fork", "tmpl"), edge("tmpl", "join")],
            start_node_id: Some("fork".to_string()),
            end_node_ids: vec!["join".to_string()],
            error_default: None,
        }
    }

    fn dynamic_context(
        graph: WorkflowGraphStructure,
        docs: Value,
        extra_config: Value,
    ) -> NodeExecutionContext {
        let vars = Arc::new(dashmap::DashMap::new());
        vars.insert("docs".to_string(), docs);
        let mut config = serde_json::json!({"fork_mode": "dynamic", "items": "${docs}"});
        if let (Some(map), Some(extra)) = (config.as_object_mut(), extra_config.as_object()) {
            for (k, v) in extra {
                map.insert(k.clone(), v.clone());
            }
        }
        let execution_id = wf_common::generate_id();
        let mut ctx = NodeExecutionContext::new(
            execution_id.clone(),
            "fork".to_string(),
            StaticNodeType::Fork,
            Value::Null,
            vars,
        )
        .with_node_config(config)
        .with_hierarchy_manager(Arc::new(
            wf_core::hierarchy::ExecutionHierarchyManager::new(
                execution_id,
                wf_types::execution::ExecutionType::Workflow,
            ),
        ));
        let mut registry = crate::handler::HandlerRegistry::new();
        registry.register(Box::new(ReverseSleepScript));
        ctx.handler_registry = Some(registry.into_arc());
        ctx.graph_structure = Some(Arc::new(graph));
        ctx
    }

    #[tokio::test]
    async fn dynamic_fanout_gathers_in_index_order() {
        let mut ctx = dynamic_context(
            dynamic_graph(),
            serde_json::json!([30, 10, 20]),
            serde_json::json!({}),
        );
        let result = ForkHandler
            .execute(&mut ctx)
            .await
            .expect("dynamic fan-out must succeed");
        let outputs = result
            .output
            .get("outputs")
            .and_then(|v| v.as_array())
            .expect("fork output carries ordered outputs");
        assert_eq!(outputs.len(), 3);
        for (idx, output) in outputs.iter().enumerate() {
            assert_eq!(
                output.get("branch_id").and_then(|v| v.as_str()),
                Some(format!("item-{idx}").as_str())
            );
            assert_eq!(
                output
                    .get("output")
                    .and_then(|o| o.get("idx"))
                    .and_then(|v| v.as_u64()),
                Some(idx as u64)
            );
        }
        let values: Vec<i64> = outputs
            .iter()
            .map(|o| {
                o.get("output")
                    .and_then(|oo| oo.get("v"))
                    .and_then(|v| v.as_i64())
                    .unwrap_or(-1)
            })
            .collect();
        assert_eq!(values, vec![60, 20, 40]);
    }

    #[tokio::test]
    async fn dynamic_empty_items_succeed_vacuously() {
        let mut ctx = dynamic_context(
            dynamic_graph(),
            serde_json::json!([]),
            serde_json::json!({}),
        );
        let result = ForkHandler
            .execute(&mut ctx)
            .await
            .expect("empty items must succeed");
        assert_eq!(result.output.get("outputs"), Some(&serde_json::json!([])));
        assert_eq!(result.next_node_ids, vec!["join".to_string()]);
    }

    #[tokio::test]
    async fn dynamic_rejects_non_array_and_over_cap() {
        let mut ctx = dynamic_context(
            dynamic_graph(),
            serde_json::json!(42),
            serde_json::json!({}),
        );
        let err = match ForkHandler.execute(&mut ctx).await {
            Ok(_) => panic!("non-array items must fail"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("must resolve to an array"));

        let mut ctx = dynamic_context(
            dynamic_graph(),
            serde_json::json!([1, 2, 3]),
            serde_json::json!({"max_items": 2}),
        );
        let err = match ForkHandler.execute(&mut ctx).await {
            Ok(_) => panic!("over-cap items must fail"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("exceeds max_items"));
    }

    #[tokio::test]
    async fn dynamic_rejects_changed_count_on_reexecution() {
        let mut ctx = dynamic_context(
            dynamic_graph(),
            serde_json::json!([1, 2, 3]),
            serde_json::json!({}),
        );
        ctx.set_internal_variable(dynamic_item_count_key("fork"), serde_json::json!(5));
        let err = match ForkHandler.execute(&mut ctx).await {
            Ok(_) => panic!("changed item count must fail"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("changed across resume"));
    }
}
