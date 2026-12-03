use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use futures::FutureExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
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
}

fn parse_fork_config(ctx: &NodeExecutionContext) -> WorkflowResult<ForkConfig> {
    let config = ctx.node_config.as_ref().unwrap_or(&Value::Null);
    let paths = config
        .get("fork_paths")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default();

    if paths.is_empty() {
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

    Ok(ForkConfig {
        paths,
        failure_strategy,
        fork_strategy,
        child_execution_timeout,
        total_branch_timeout,
        wait_for_completion,
        message_inputs,
    })
}

struct ForkRuntime {
    graph: Option<WorkflowGraphStructure>,
    join_node_id: Option<String>,
    event_bus: Option<Arc<EventBus>>,
    branch_input: Value,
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
    fn branch_run_context(&self, child_execution_timeout: u64) -> BranchRunContext {
        BranchRunContext {
            parent_execution_id: self.execution_id.clone(),
            parent_manager: self.parent_manager.clone(),
            checkpoint_scope: self.checkpoint_scope.clone(),
            file_scope: self.file_scope.clone(),
            parent_checkpoints_enabled: self.parent_checkpoints_enabled,
            node_id: self.node_id.clone(),
            graph: self.graph.clone(),
            join_node_id: self.join_node_id.clone(),
            branch_input: self.branch_input.clone(),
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
                fork_registries: self.branch_ctx.fork_registries.clone(),
                fork_registry: self.branch_ctx.fork_registry.clone(),
                fork_message_inputs: self.branch_ctx.fork_message_inputs.clone(),
                merge_strategies: self.branch_ctx.merge_strategies.clone(),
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
                runtime.branch_run_context(child_execution_timeout),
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
        let run_ctx = runtime.branch_run_context(child_execution_timeout);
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
            runtime.branch_run_context(child_execution_timeout),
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

        emit_fork_event(
            event_bus.as_ref(),
            EventType::ForkStarted,
            &execution_id,
            HashMap::from([
                (
                    wf_execution_shared::context::node_metadata::BRANCH_COUNT.to_string(),
                    Value::Number(serde_json::Number::from(cfg.paths.len() as u64)),
                ),
                ("node_id".to_string(), Value::String(node_id.clone())),
            ]),
        );

        let graph: Option<WorkflowGraphStructure> =
            ctx.graph_structure.as_ref().map(|g| (**g).clone());

        let handlers = resolve_handler_registry(ctx)?;
        // The JOIN node is derived structurally: the earliest JOIN-type
        // node all branch edges converge to (no config string matching).
        let join_node_id = graph.as_ref().and_then(|g| find_join_node(g, &node_id));

        // Pre-generate a branch execution id per path so the branch events
        // and the fork registry carry the branch's own identity.
        let branches: Vec<(Value, wf_types::Id)> = cfg
            .paths
            .iter()
            .map(|p| (p.clone(), wf_common::generate_id()))
            .collect();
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

        let runtime = ForkRuntime {
            graph,
            join_node_id: join_node_id.clone(),
            event_bus: event_bus.clone(),
            branch_input: ctx.input.clone(),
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
                fork_registries: ctx.fork_registries.clone(),
                fork_registry: registry,
                fork_message_inputs: cfg.message_inputs.clone(),
                merge_strategies: ctx.merge_strategies.clone(),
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

        let results: Vec<BranchResult> = if cfg.fork_strategy == "serial" {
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
                    Value::Number(serde_json::Number::from(cfg.paths.len() as u64)),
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
                Value::Number(serde_json::Number::from(cfg.paths.len() as u64)),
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
