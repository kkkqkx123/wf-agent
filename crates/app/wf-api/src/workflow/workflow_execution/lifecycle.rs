use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use wf_core::registry::MutableRegistry;
use wf_execution_shared::hooks::types::HookDefinition;
use wf_execution_shared::types::execution_entity::{ExecutionEntity, ExecutionStatus};
use wf_storage::adapter::base::BaseStorageAdapter;
use wf_tools::callback::WorkflowOutput;
use wf_types::execution::RetryPolicy;
use wf_types::workflow_execution::{WorkflowExecutionOptions, WorkflowGraphStructure};
use wf_types::Id;
use wf_workflow::entity::WorkflowExecutionEntity;

use crate::infra::context::ApiContext;
use crate::infra::error::ApiError;
use crate::infra::stream::{spawn_execution_stream, ExecutionEventStream};

use super::checkpoint::{attach_checkpoints, entity_resume_snapshot};

/// Default wall-clock timeout applied to a workflow execution when the caller
/// does not set `WorkflowExecutionOptions::timeout` and no engine budget is
/// configured (see `entry_timeout_ms`).
pub const DEFAULT_EXECUTION_TIMEOUT_MS: u64 = 300_000;

/// Wall-clock budget applied at the API boundary around an execution.
///
/// An explicit `options.timeout` always wins; `Some(0)` disables the entry
/// bound entirely (`None` result) so the run is not killed by a wall clock.
/// Otherwise the effective entry budget is the built-in default raised to
/// the engine `max_execution_time` (seeded from the configured execution
/// limits), so the API layer never clamps a run below the budget the engine
/// was configured to honor.
pub(crate) fn entry_timeout_ms(options: &WorkflowExecutionOptions) -> Option<u64> {
    match options.timeout {
        Some(0) => None,
        Some(timeout) => Some(timeout),
        None => Some(
            DEFAULT_EXECUTION_TIMEOUT_MS
                .max(options.max_execution_time.filter(|b| *b > 0).unwrap_or(0)),
        ),
    }
}

/// Run an execution future under the optional entry wall clock. `None`
/// skips the wrapper so the execution proceeds without an API-level time
/// limit.
async fn run_with_optional_entry_timeout<F, T>(
    timeout_ms: Option<u64>,
    future: F,
) -> crate::infra::error::ApiResult<T>
where
    F: std::future::Future<Output = crate::infra::error::ApiResult<T>>,
{
    match timeout_ms {
        Some(ms) => crate::infra::error::with_timeout(Duration::from_millis(ms), future).await,
        None => future.await,
    }
}

/// Parameters for executing a stored workflow.
#[derive(Debug, Clone, Default)]
pub struct ExecuteWorkflowParams {
    pub workflow_id: String,
    /// Pinned workflow version to execute. `None` runs the stored definition
    /// as it stands; `Some` loads that saved version instead.
    pub version: Option<String>,
    /// Top-level execution input exposed as the `input` variable.
    pub input: Option<Value>,
    /// Execution options; `None` uses engine defaults.
    pub options: Option<WorkflowExecutionOptions>,
    /// Debug marker for direct subworkflow runs. Metadata only; the engine
    /// never reads it for budgets or scheduling.
    pub debug: Option<bool>,
    /// Canonical business directory that created the run. Stamped onto the
    /// live entity and the persisted record; `None` marks engine-origin
    /// runs without a requesting directory.
    pub directory: Option<String>,
}

/// Load the workflow definition an execution runs against.
///
/// A pinned version reads that saved version; otherwise the stored
/// definition is used. A missing workflow or version surfaces as not-found
/// instead of falling back to another definition.
async fn resolve_definition(
    ctx: &ApiContext,
    workflow_id: &str,
    version: Option<&str>,
) -> crate::infra::error::ApiResult<wf_types::workflow::WorkflowDefinition> {
    match version {
        Some(pinned) => {
            crate::workflow::version::get_workflow_version(ctx, workflow_id, pinned).await
        }
        None => ctx
            .storage
            .workflow
            .load(workflow_id)
            .await?
            .ok_or_else(|| crate::infra::error::not_found("workflow", workflow_id)),
    }
}

/// Typed input gate against the workflow variable declarations. `strict`
/// rejects unknown top-level keys; the definition side owns the switch.
/// Unknown keys pass for forward compatibility when `strict` is false;
/// keys with a declared `VariableValueType` must match it. Shape errors
/// reuse the W1-W3 wording.
pub fn validate_workflow_input_with_variables_and_policy(
    input: Option<&Value>,
    variables: Option<&[wf_types::workflow_execution::VariableDefinition]>,
    strict: bool,
) -> Result<(), crate::infra::error::ApiError> {
    wf_types::workflow_execution::validate_workflow_input_against_variables_with_policy(
        input, variables, strict,
    )
    .map_err(crate::infra::error::ApiError::Validation)
}

/// Shared workflow input shape gate (rules W1-W3): missing or null is no
/// input, a JSON object passes through, anything else (array, string,
/// number, boolean) is a validation error. Per-workflow variable types are
/// checked separately by `validate_workflow_input_with_variables` after the
/// definition is loaded; this gate only enforces the top-level shape so
/// free-form strings can never reach the engine as `input`.
pub fn validate_workflow_input(input: Option<&Value>) -> Result<(), crate::infra::error::ApiError> {
    wf_types::workflow_execution::validate_workflow_input_shape(input)
        .map_err(crate::infra::error::ApiError::Validation)
}

/// Shared runtime budget gate: numeric budgets must be positive when set.
/// Zero would clamp the run below any useful budget instead of meaning
/// "unset", so every zero budget is reported together rather than one
/// at a time.
pub fn validate_runtime_options(
    options: Option<&WorkflowExecutionOptions>,
) -> Result<(), crate::infra::error::ApiError> {
    let Some(options) = options else {
        return Ok(());
    };
    let positive = [
        ("max_steps", options.max_steps.map(|v| v as u64)),
        (
            "max_navigation_multiplier",
            options.max_navigation_multiplier.map(|v| v as u64),
        ),
        (
            "loop_max_iterations_cap",
            options.loop_max_iterations_cap.map(|v| v as u64),
        ),
        (
            "cycle_max_revisits_per_node",
            options.cycle_max_revisits_per_node.map(|v| v as u64),
        ),
    ];
    let issues: Vec<String> = positive
        .into_iter()
        .filter(|(_, value)| *value == Some(0))
        .map(|(name, _)| format!("workflow {name} must be a positive number when set"))
        .collect();
    if issues.is_empty() {
        return Ok(());
    }
    Err(crate::infra::error::ApiError::Validation(format!(
        "workflow budgets validation failed ({} error(s)): {}",
        issues.len(),
        issues.join("; "),
    )))
}

/// Combined entry gate for the definition-independent checks: top-level
/// input shape plus runtime budgets. Both are reported together so one
/// round trip surfaces the whole entry problem set; the declared-variable
/// gate runs after the definition loads and reports its own complete set.
pub fn validate_workflow_entry(
    input: Option<&Value>,
    options: Option<&WorkflowExecutionOptions>,
) -> Result<(), crate::infra::error::ApiError> {
    let mut issues = Vec::new();
    if let Err(crate::infra::error::ApiError::Validation(reason)) = validate_workflow_input(input) {
        issues.push(reason);
    }
    if let Err(crate::infra::error::ApiError::Validation(reason)) =
        validate_runtime_options(options)
    {
        issues.push(reason);
    }
    if issues.is_empty() {
        return Ok(());
    }
    Err(crate::infra::error::ApiError::Validation(format!(
        "workflow request validation failed ({} error(s)): {}",
        issues.len(),
        issues.join("; "),
    )))
}

/// Execute a workflow to completion and await its output.
///
/// Bounded by a wall-clock timeout resolved by `entry_timeout_ms`: an
/// explicit `options.timeout` (ms) when set (`0` disables the bound),
/// otherwise the built-in default raised to the engine budget. An elapse
/// maps onto `ApiError::Timeout`.
pub async fn execute(
    ctx: &ApiContext,
    mut params: ExecuteWorkflowParams,
) -> crate::infra::error::ApiResult<WorkflowOutput> {
    validate_workflow_entry(params.input.as_ref(), params.options.as_ref())?;
    let mut definition =
        resolve_definition(ctx, &params.workflow_id, params.version.as_deref()).await?;
    params.input = crate::workflow::composition::apply_input_defaults(
        params.input,
        definition.variables.as_deref(),
    );
    validate_workflow_input_with_variables_and_policy(
        params.input.as_ref(),
        definition.variables.as_deref(),
        definition.input_strict == Some(true),
    )?;
    // The entity spawns before graph resolution so resolution can
    // register this execution's frozen trigger pins under its id; a
    // resolution failure unregisters the placeholder again.
    let version = params.version.clone().or(definition.version.clone());
    let entity = spawn_entity(ctx, &params.workflow_id, version, params.directory.clone());
    entity.set_debug_run(params.debug);
    let graph = match super::graph::resolve_graph_for_definition(
        ctx,
        &params.workflow_id,
        &mut definition,
        Some(entity.id().as_str()),
    )
    .await
    {
        Ok(graph) => graph,
        Err(error) => {
            ctx.workflow_executions.unregister(entity.id().as_str());
            ctx.execution_contexts
                .unregister_trigger_pins(entity.id().as_str());
            return Err(error);
        }
    };
    let hooks = hooks_for_definition(&definition);
    let options = resolve_options(
        ctx,
        &entity,
        Some(&definition),
        params.input,
        params.options,
    )
    .await?;
    let timeout_ms = entry_timeout_ms(&options);
    let retry_policy = definition
        .config
        .as_ref()
        .and_then(|config| config.retry_policy.clone());
    let result = run_with_optional_entry_timeout(
        timeout_ms,
        run_workflow(
            ctx,
            entity.clone(),
            graph,
            hooks,
            options,
            retry_policy,
            definition_requires_bindings(&definition),
        ),
    )
    .await;
    // The pin set lives exactly as long as the execution.
    ctx.execution_contexts
        .unregister_trigger_pins(entity.id().as_str());
    match result {
        Ok(output) => Ok(output),
        Err(e) => {
            finalize_failed(ctx, &entity).await;
            Err(e)
        }
    }
}

/// Rerun a recorded workflow execution as a server-side lineage link.
///
/// The old record supplies workflow id, pinned version and input; the new
/// run executes through the normal path and its persisted record is then
/// patched to point back at the rerun source. A failed new run still
/// records the link when its record exists, so the attempt stays visible.
pub async fn rerun(
    ctx: &ApiContext,
    execution_id: &str,
) -> crate::infra::error::ApiResult<WorkflowOutput> {
    let source = super::super::execution::get_execution(ctx, execution_id).await?;
    let params = ExecuteWorkflowParams {
        workflow_id: source.workflow_id.to_string(),
        version: source.workflow_version.clone(),
        input: source.input.clone(),
        options: None,
        debug: source.debug,
        // Ownership follows the lineage, not the requesting directory.
        directory: source.directory.clone(),
    };
    let output = execute(ctx, params).await?;
    if let Ok(Some(mut record)) = ctx
        .storage
        .workflow_execution
        .load(&output.execution_id.to_string())
        .await
    {
        record.rerun_of = Some(wf_types::Id::from(execution_id.to_string()));
        let _ = ctx.storage.workflow_execution.save(&record).await;
    }
    Ok(output)
}

/// Execute a workflow and stream engine events (`WorkflowExecutionStarted`,
/// `NodeStarted`, `NodeCompleted`, `WorkflowExecutionCompleted`, ...)
/// emitted for the execution, ending with `Completed` / `Failed`.
///
/// Returns the generated `execution_id` alongside the stream so the caller
/// can `pause` / `cancel` the backing execution.
pub async fn stream(
    ctx: Arc<ApiContext>,
    mut params: ExecuteWorkflowParams,
) -> crate::infra::error::ApiResult<(Id, ExecutionEventStream)> {
    validate_workflow_entry(params.input.as_ref(), params.options.as_ref())?;
    let mut definition =
        resolve_definition(&ctx, &params.workflow_id, params.version.as_deref()).await?;
    params.input = crate::workflow::composition::apply_input_defaults(
        params.input,
        definition.variables.as_deref(),
    );
    validate_workflow_input_with_variables_and_policy(
        params.input.as_ref(),
        definition.variables.as_deref(),
        definition.input_strict == Some(true),
    )?;
    // As in `execute`: spawn first so resolution registers this
    // execution's trigger pins under its id.
    let version = params.version.clone().or(definition.version.clone());
    let entity = spawn_entity(&ctx, &params.workflow_id, version, params.directory.clone());
    entity.set_debug_run(params.debug);
    let graph = match super::graph::resolve_graph_for_definition(
        &ctx,
        &params.workflow_id,
        &mut definition,
        Some(entity.id().as_str()),
    )
    .await
    {
        Ok(graph) => graph,
        Err(error) => {
            ctx.workflow_executions.unregister(entity.id().as_str());
            ctx.execution_contexts
                .unregister_trigger_pins(entity.id().as_str());
            return Err(error);
        }
    };
    let hooks = hooks_for_definition(&definition);
    let execution_id = entity.id().clone();
    let (stream, sink) =
        spawn_execution_stream(Some(ctx.event_bus.clone()), execution_id.to_string());
    let options = resolve_options(
        &ctx,
        &entity,
        Some(&definition),
        params.input,
        params.options,
    )
    .await?;
    let timeout_ms = entry_timeout_ms(&options);
    let retry_policy = definition
        .config
        .as_ref()
        .and_then(|config| config.retry_policy.clone());
    let execution_key = execution_id.to_string();
    let driver_ctx = ctx.clone();
    let driver_key = execution_key.clone();
    let handle = tokio::spawn(async move {
        let outcome = run_with_optional_entry_timeout(
            timeout_ms,
            run_workflow(
                &driver_ctx,
                entity.clone(),
                graph,
                hooks,
                options,
                retry_policy,
                definition_requires_bindings(&definition),
            ),
        )
        .await;
        match outcome {
            Ok(output) => {
                let iterations = entity.state.read().await.completed_nodes().len() as u32;
                sink.completed(output.result, iterations).await;
            }
            Err(e) => {
                finalize_failed(&driver_ctx, &entity).await;
                sink.failed(e.to_string()).await;
            }
        }
        driver_ctx
            .execution_contexts
            .unregister_trigger_pins(&driver_key);
        driver_ctx.release_managed_backends_for(&driver_key).await;
        driver_ctx.execution_tasks.unregister(&driver_key);
    });
    // Track the detached driver so teardown (`ctx.shutdown_executions`) can abort it
    // instead of letting it run out the execution timeout. The stream also
    // holds the handle and aborts it when the consumer disconnects.
    ctx.execution_tasks
        .register(execution_key.clone(), handle.abort_handle());
    Ok((execution_id, stream.with_task(handle)))
}

/// Pause a running workflow execution (checked between nodes).
pub async fn pause(ctx: &ApiContext, execution_id: &str) -> crate::infra::error::ApiResult<()> {
    let entity = live_entity(ctx, execution_id)?;
    entity.pause().await?;
    // Pause expiry mirrors the agent loop: a detached timer stops an
    // execution that stays paused past its configured budget. The timer
    // re-checks on wake so a timely resume is never disturbed.
    if let Some(max_pause) = execution_options(ctx, &entity).await.max_pause_duration {
        if max_pause > 0 {
            let watched = entity.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(max_pause)).await;
                if watched.state.read().await.status() == ExecutionStatus::Paused {
                    tracing::warn!(
                        execution_id = %watched.id(),
                        max_pause_duration = max_pause,
                        "Workflow execution pause timeout exceeded, stopping execution"
                    );
                    let _ = watched.stop().await;
                }
            });
        }
    }
    Ok(())
}

/// Resume with an operator payload applied before the run continues.
///
/// The payload rides the held-back injection channel, so it never touches a
/// node that is still running and never enters storage. Names and size are
/// checked here, before the execution state changes: a rejected payload
/// leaves the execution exactly where it was, still paused on the same node.
/// An empty payload is a plain resume.
pub async fn resume_with_payload(
    ctx: &ApiContext,
    execution_id: &str,
    payload: std::collections::HashMap<String, Value>,
) -> crate::infra::error::ApiResult<WorkflowOutput> {
    if payload.is_empty() {
        return resume(ctx, execution_id).await;
    }
    wf_workflow::policy_pause::validate_policy_patch_size(&payload)
        .map_err(ApiError::Validation)?;
    // Sorted so the buffer order and the audit trail do not depend on hash
    // iteration order.
    let mut names: Vec<String> = payload.keys().cloned().collect();
    names.sort();
    for name in names {
        let value = payload.get(&name).cloned().unwrap_or(Value::Null);
        crate::workflow::variable_injection::submit_variable_injection(
            ctx,
            execution_id,
            name,
            value,
            Some("policy_pause_resume"),
            Some("on_resume"),
        )
        .await?;
    }
    resume(ctx, execution_id).await
}

/// Resume a paused workflow execution and drive it to completion, returning
/// the resumed `WorkflowExecutionResult`.
///
/// The coordinator is re-seeded from the entity's completed node outputs
/// and current node, then runs the remaining graph. The resolved
/// input/options captured at `execute` time are restored automatically.
pub async fn resume(
    ctx: &ApiContext,
    execution_id: &str,
) -> crate::infra::error::ApiResult<WorkflowOutput> {
    let entity = live_entity(ctx, execution_id)?;

    // A completed execution carries its result on the entity (mirrored by
    // the execution callback); return it instead of re-driving a terminal
    // state machine through `start()` (Completed -> Running is illegal).
    if entity.state.read().await.status() == ExecutionStatus::Completed {
        if let Some(result) = entity.output().await {
            return Ok(WorkflowOutput {
                execution_id: entity.id().clone(),
                result,
            });
        }
        return Err(ApiError::Validation(format!(
            "execution {execution_id} already completed without output"
        )));
    }
    if entity.state.read().await.status().is_terminal() {
        return Err(ApiError::Validation(format!(
            "execution {execution_id} is terminal and cannot resume; restore from checkpoint instead"
        )));
    }

    let workflow_id = entity.workflow_id().to_string();
    let mut definition =
        resolve_definition(ctx, &workflow_id, entity.workflow_version().as_deref()).await?;
    // A bound workflow resumed without resolved bindings would run outside
    // the policy-narrowed scope captured at execute time; reject it loudly.
    if definition_requires_bindings(&definition) {
        guard_bindings_resolved(&entity)?;
    }
    let options = execution_options(ctx, &entity).await;
    let persisted_input: Option<Value> = options
        .input
        .clone()
        .or_else(|| entity.get_variable("input"));
    let resume_report = wf_types::workflow_execution::validate_resumed_workflow_input(
        persisted_input.as_ref(),
        definition.variables.as_deref(),
    );
    if !resume_report.hard_errors.is_empty() {
        return Err(ApiError::Validation(format!(
            "execution {execution_id} cannot resume: {}",
            resume_report.hard_errors.join("; ")
        )));
    }
    if !resume_report.warnings.is_empty() {
        tracing::warn!(
            execution_id = %execution_id,
            warnings = ?resume_report.warnings,
            "resumed workflow input differs from the current definition; continuing with persisted input"
        );
        let _ = ctx.event_bus.publish(wf_types::events::BaseEvent {
            id: wf_common::generate_id(),
            r#type: wf_types::events::EventType::WorkflowExecutionResumed,
            timestamp: wf_common::now(),
            workflow_id: Some(wf_types::Id::from(workflow_id.clone())),
            execution_id: Some(wf_types::Id::from(execution_id.to_string())),
            agent_loop_id: None,
            event_name: Some("resume_input_warnings".to_string()),
            metadata: Some(std::collections::HashMap::from([(
                "warnings".to_string(),
                serde_json::json!(resume_report.warnings),
            )])),
        });
    }
    let graph = super::graph::resolve_graph_for_definition(
        ctx,
        &workflow_id,
        &mut definition,
        Some(execution_id),
    )
    .await?;
    let checkpoints_enabled = options.enable_checkpoints.unwrap_or(true);
    let retry_policy = definition
        .config
        .as_ref()
        .and_then(|config| config.retry_policy.clone());
    let effective_manager = effective_checkpoint_manager(ctx, &entity, &options);
    let exec_ctx = ctx
        .workflow_host()
        .executor_context(&entity, options, retry_policy);

    let mut coordinator = ctx.workflow_host().coordinator(exec_ctx, graph, &entity)?;
    coordinator = attach_checkpoints(
        coordinator,
        ctx,
        checkpoints_enabled,
        entity.get_hierarchy_depth(),
        effective_manager.as_ref(),
    );
    let snapshot = entity_resume_snapshot(ctx, &entity).await;
    coordinator.resume_from(&snapshot);

    entity.resume().await?;

    // Held-back operator updates land before the remaining graph re-drives,
    // so the resumed execution observes them from its first boundary.
    coordinator
        .apply_on_resume_variable_injections(&entity)
        .await;

    // Resume replays a persisted input, so this point observes but cannot
    // rewrite: the snapshot already holds the value the start node will read.
    let resumed_input = persisted_input.clone().unwrap_or(Value::Null);
    let rewritten = ctx
        .workflow_host()
        .rewrite_input(&entity, &resumed_input)
        .await;
    if rewritten != resumed_input {
        tracing::warn!(
            execution_id = entity.id().as_str(),
            "middleware rewrote the input of a resumed execution; the rewrite is ignored because resume replays the persisted input"
        );
    }

    let resumed_result = coordinator.execute().await;
    // The resumed run re-froze its trigger pins at resolution; they end
    // with this drive, and a later resume freezes them again.
    ctx.execution_contexts.unregister_trigger_pins(execution_id);
    cleanup_workspace_execution(ctx, &entity);
    match resumed_result {
        Ok(result) => {
            let result = ctx.workflow_host().rewrite_output(&entity, &result).await;
            Ok(WorkflowOutput {
                execution_id: entity.id().clone(),
                result,
            })
        }
        Err(e) => {
            mark_failed(&entity);
            Err(e.into())
        }
    }
}

/// Cancel (stop) a running workflow execution.
pub async fn cancel(ctx: &ApiContext, execution_id: &str) -> crate::infra::error::ApiResult<()> {
    let entity = live_entity(ctx, execution_id)?;
    entity.stop().await?;
    Ok(())
}

/// Query the live status of a workflow execution.
///
/// Returns the typed [`wf_types::ExecutionStatus`] (the persisted status
/// contract) instead of a Debug string, so callers can match without
/// string parsing. A timeout in the engine state reads as `Timeout`.
pub async fn status(
    ctx: &ApiContext,
    execution_id: &str,
) -> crate::infra::error::ApiResult<wf_types::ExecutionStatus> {
    let entity = live_entity(ctx, execution_id)?;
    let status: wf_types::ExecutionStatus = entity.state.read().await.status().into();
    Ok(status)
}

pub(crate) fn live_entity(
    ctx: &ApiContext,
    execution_id: &str,
) -> crate::infra::error::ApiResult<Arc<WorkflowExecutionEntity>> {
    ctx.workflow_execution(execution_id)
        .ok_or_else(|| ApiError::execution_not_found(execution_id))
}

fn spawn_entity(
    ctx: &ApiContext,
    workflow_id: &str,
    version: Option<wf_types::Version>,
    directory: Option<String>,
) -> Arc<WorkflowExecutionEntity> {
    let execution_id = wf_common::generate_id();
    let entity = Arc::new(
        WorkflowExecutionEntity::new(
            wf_types::Id::from(execution_id.clone()),
            wf_types::Id::from(workflow_id.to_string()),
        )
        .with_workflow_version(version)
        .with_directory(directory),
    );
    let _ = ctx
        .workflow_executions
        .register(execution_id, entity.clone());
    entity
}

/// True when the definition declares non-empty directory-policy bindings.
pub(crate) fn definition_requires_bindings(
    definition: &wf_types::workflow::WorkflowDefinition,
) -> bool {
    definition
        .config
        .as_ref()
        .and_then(|config| config.directories.as_ref())
        .is_some_and(|bindings| !bindings.is_empty())
}

/// Fail-closed structural guard: directory bindings must resolve before a
/// bound workflow launches. A launch path that skips `resolve_options` would
/// otherwise run with an un-narrowed file scope, which silently grants write
/// access the policy withdraws.
pub(crate) fn guard_bindings_resolved(
    entity: &WorkflowExecutionEntity,
) -> crate::infra::error::ApiResult<()> {
    if entity.get_variable(super::super::directory_policy::BINDINGS_RESOLVED_VAR)
        == Some(serde_json::Value::Bool(true))
    {
        Ok(())
    } else {
        Err(crate::infra::error::ApiError::Validation(
            "workflow declares directory bindings but they were not resolved before launch"
                .to_string(),
        ))
    }
}

/// Resolve the effective execution options, storing them on the entity so
/// a later `resume` rebuilds the same input/options. Directory policy
/// bindings declared by the definition are resolved here (before any node
/// runs) and fail the launch closed when they cannot be satisfied.
async fn resolve_options(
    ctx: &ApiContext,
    entity: &WorkflowExecutionEntity,
    definition: Option<&wf_types::workflow::WorkflowDefinition>,
    input: Option<Value>,
    options: Option<WorkflowExecutionOptions>,
) -> crate::infra::error::ApiResult<WorkflowExecutionOptions> {
    let mut merged = crate::workflow::composition::resolve_options(definition, input, options);
    // Fill the wall-clock budgets from the configured execution defaults when
    // the caller and definition left them unset, so `limits` is the single
    // source rather than the engine's hardcoded per-node fallback. Explicit
    // caller/definition values always win (including explicit `0`, which
    // disables the bound).
    if let Some(defaults) = ctx
        .execution_limits
        .as_ref()
        .and_then(|limits| limits.execution_defaults.as_ref())
    {
        if merged.node_timeout.is_none() {
            merged.node_timeout = defaults.node_timeout_ms;
        }
        if merged.max_execution_time.is_none() {
            merged.max_execution_time = defaults.max_execution_time_ms;
        }
    }
    if let Some(definition) = definition {
        let has_bindings = definition
            .config
            .as_ref()
            .and_then(|config| config.directories.as_ref())
            .is_some_and(|bindings| !bindings.is_empty());
        if has_bindings {
            let directory = entity.directory();
            let workspace_root = super::super::directory_policy::workspace_root_from_execution(
                ctx,
                directory.as_deref(),
                merged.file_scope.as_ref(),
            )
            .ok_or_else(|| {
                crate::infra::error::ApiError::Validation(
                    "directory policy bindings require a workspace directory".to_string(),
                )
            })?;
            let execution_id = entity.id().to_string();
            let mut input_value = merged.input.take();
            let resolved = super::super::directory_policy::resolve_bindings(
                ctx,
                definition,
                &execution_id,
                &workspace_root,
                &mut input_value,
                merged.file_scope.as_ref(),
            )
            .await?;
            merged.input = input_value;
            if let Some(resolved) = resolved {
                merged.file_scope = Some(resolved.scope);
                for (name, value) in resolved.variables {
                    entity.set_variable(name, value);
                }
            }
            // Mark the entity only after a fully successful resolution so the
            // launch guard rejects partially bound launches.
            entity.set_variable(
                super::super::directory_policy::BINDINGS_RESOLVED_VAR,
                serde_json::Value::Bool(true),
            );
        }
    }
    // Seed the engine-visible `input` variable and the bound directory
    // variables on the shared entity before the coordinator clones its
    // variable store: node templates (`${input.requirement}`,
    // `${plan_path}`, `${plan_session_dir}`) resolve from that store.
    if let Some(input) = merged.input.clone() {
        entity.set_variable("input", input);
    }
    if let Ok(value) = serde_json::to_value(&merged) {
        entity.set_variable(wf_workflow::entity::EXECUTION_OPTIONS_VAR, value);
    }
    Ok(merged)
}

/// Reconstruct the execution options captured at `execute` time.
pub(crate) async fn execution_options(
    ctx: &ApiContext,
    entity: &WorkflowExecutionEntity,
) -> WorkflowExecutionOptions {
    let _ = ctx;
    entity
        .get_variable(wf_workflow::entity::EXECUTION_OPTIONS_VAR)
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_else(default_options)
}

/// Run a workflow against the shared context, driving the entity so
/// external `pause` / `resume` / `cancel` calls apply to the live execution.
/// The coordinator persists the `WorkflowExecution` record through the shared
/// state manager at start and on every terminal exit; `execute` / `stream`
/// additionally finalize the record when a wall-clock timeout drops the
/// coordinator before it can write one.
async fn run_workflow(
    ctx: &ApiContext,
    entity: Arc<WorkflowExecutionEntity>,
    graph: WorkflowGraphStructure,
    hooks: Vec<HookDefinition>,
    options: WorkflowExecutionOptions,
    retry_policy: Option<RetryPolicy>,
    bindings_required: bool,
) -> crate::infra::error::ApiResult<WorkflowOutput> {
    if bindings_required {
        guard_bindings_resolved(&entity)?;
    }
    let checkpoints_enabled = options.enable_checkpoints.unwrap_or(true);
    let mut options = options;
    // Middleware input shaping runs before the coordinator exists, so the
    // start node reads the rewritten input (ordering: preprocess -> rewrite ->
    // WORKFLOW_BEFORE hook -> execute).
    if let Some(input) = options.input.clone() {
        let rewritten = ctx.workflow_host().rewrite_input(&entity, &input).await;
        options.input = Some(rewritten);
    }
    let effective_manager = effective_checkpoint_manager(ctx, &entity, &options);
    let exec_ctx = ctx
        .workflow_host()
        .executor_context(&entity, options, retry_policy);

    let _ = entity.state.write().await.start();

    // Node hooks publish HOOK_TRIGGERED events on the shared event bus
    // (carried by the execution context).
    let mut coordinator = ctx
        .workflow_host()
        .coordinator(exec_ctx, graph, &entity)?
        .with_hooks(hooks);
    coordinator = attach_checkpoints(
        coordinator,
        ctx,
        checkpoints_enabled,
        entity.get_hierarchy_depth(),
        effective_manager.as_ref(),
    );

    let result = coordinator.execute().await;
    cleanup_workspace_execution(ctx, &entity);
    let result = match result {
        Ok(output) => Ok(ctx.workflow_host().rewrite_output(&entity, &output).await),
        Err(error) => Err(error),
    };
    match result {
        Ok(output) => {
            // Mirror the final outcome onto the entity exposed through the
            // registry so later `resume` / status queries observe the
            // settled result without re-driving the terminal state machine.
            entity.set_output(output.clone()).await;
            Ok(WorkflowOutput {
                execution_id: entity.id().clone(),
                result: output,
            })
        }
        Err(e) => Err(e.into()),
    }
}

/// Convert the hook points carried by a resolved definition into executable
/// hook definitions.
fn hooks_for_definition(
    definition: &wf_types::workflow::WorkflowDefinition,
) -> Vec<HookDefinition> {
    definition
        .hooks
        .as_ref()
        .map(|hooks| hooks.iter().map(Into::into).collect())
        .unwrap_or_default()
}

pub(crate) fn default_options() -> WorkflowExecutionOptions {
    WorkflowExecutionOptions {
        policy_pause: None,
        file_scope: None,
        input: None,
        max_steps: None,
        timeout: None,
        max_execution_time: None,
        enable_checkpoints: Some(true),
        node_timeout: None,
        max_pause_duration: None,
        max_navigation_multiplier: None,
        loop_max_iterations_cap: None,
        cycle_max_revisits_per_node: None,
    }
}

fn effective_checkpoint_manager(
    ctx: &ApiContext,
    entity: &WorkflowExecutionEntity,
    options: &WorkflowExecutionOptions,
) -> Option<wf_checkpoint::FileCheckpointManager> {
    let base = entity
        .directory()
        .as_deref()
        .and_then(|directory| {
            ctx.file_checkpoint_manager_for_directory(std::path::Path::new(directory))
        })
        .or_else(|| ctx.file_checkpoint_manager().cloned())?;
    let Some(scope) = options.file_scope.as_ref() else {
        return Some(base);
    };
    let ignore_patterns = scope.checkpoint_ignore_layers.clone().unwrap_or_default();
    let force_include = scope
        .checkpoint_force_include_prefixes
        .clone()
        .unwrap_or_default();
    if ignore_patterns.is_empty() && force_include.is_empty() {
        return Some(base);
    }
    Some(base.with_directory_policy_checkpoint_rules(&ignore_patterns, &force_include))
}

fn cleanup_workspace_execution(ctx: &ApiContext, entity: &WorkflowExecutionEntity) {
    let coordinator = entity
        .directory()
        .as_deref()
        .and_then(|directory| ctx.coordinator_for_directory(std::path::Path::new(directory)))
        .or_else(|| ctx.workspace_coordinator().cloned());
    if let Some(coordinator) = coordinator {
        coordinator.clear_execution(entity.id().as_str());
    }
}

fn mark_failed(entity: &WorkflowExecutionEntity) {
    if let Ok(mut state) = entity.state.try_write() {
        let _ = state.fail("execution failed".to_string());
    }
}

/// Finalize a workflow execution that left the coordinator before writing a
/// terminal record — a wall-clock timeout drops the coordinator mid-run, so
/// the start record stays `Running`. Marks the entity failed and flips the
/// persisted record to `Failed` to match.
async fn finalize_failed(ctx: &ApiContext, entity: &WorkflowExecutionEntity) {
    mark_failed(entity);
    ctx.state_manager
        .update_workflow_status(entity.id(), &wf_types::ExecutionStatus::Failed)
        .await;
}
