use std::sync::Arc;
use std::time::Duration;

use wf_tools::callback::AgentLoopOutput;

use crate::infra::context::ApiContext;
use crate::infra::error::ApiError;
use crate::infra::stream::ExecutionEventStream;
use wf_execution_shared::types::execution_entity::ExecutionEntity;
use wf_storage::adapter::base::BaseStorageAdapter;

use super::*;

pub async fn run(
    ctx: &ApiContext,
    mut params: RunAgentLoopParams,
) -> crate::infra::error::ApiResult<AgentLoopOutput> {
    params.input.message = wf_types::message::sanitize_user_text(&params.input.message);
    params.input.conversation =
        crate::agent::agent_message::normalize_imported_conversation(params.input.conversation);
    if let Some(previous) = params.previous_model.as_deref() {
        params.input.conversation = crate::llm::migrate_history_for_profile_change(
            ctx,
            &params.input.conversation,
            Some(previous),
            &params.config.model,
        )?;
    }
    gate_agent_config(ctx, &params.config)?;
    gate_agent_input(&params.input, Some(&params.config))?;
    let agent_loop_id = params
        .agent_loop_id
        .clone()
        .unwrap_or_else(|| wf_types::Id::from(wf_common::generate_id()));
    reject_ephemeral_id_reuse(ctx, agent_loop_id.as_str(), &params.config).await?;
    reject_live_restricted_reuse(ctx, agent_loop_id.as_str())?;
    let coordinator = coordinator_for(ctx, &params, Some(agent_loop_id.as_str()))
        .with_agent_loop_id(agent_loop_id.clone());
    let timeout_ms = agent_timeout_ms(&params.config);
    let config = params.config.clone();
    let input = params.input.clone();
    let outcome =
        crate::infra::error::with_timeout(Duration::from_millis(timeout_ms), async move {
            coordinator.execute(config, input).await.map_err(Into::into)
        })
        .await;
    match outcome {
        Ok(output) => {
            // Persist the produced conversation so agent-loop messages are
            // queryable through `message::save` (storage injected via the
            // shared context, mirroring the checkpoint wiring pattern).
            // Messages are scoped to the per-run agent loop id.
            super::checkpoint::persist_conversation(
                ctx,
                &output.agent_loop_id,
                &output.conversation,
            )
            .await;
            ctx.release_managed_backends_for(&output.agent_loop_id.to_string())
                .await;
            Ok(output)
        }
        Err(e) => {
            // A wall-clock timeout drops the coordinator mid-loop: the
            // start record stays `Running`. Mark the live entity failed
            // and persist the terminal record so the agent execution store
            // reflects the failure.
            if let Some(entity) = ctx.agent_loop(&agent_loop_id.to_string()) {
                if let Err(terr) = entity.state.write().await.fail(e.to_string()) {
                    tracing::warn!(
                        error = %terr,
                        "failed to mark live agent entity failed after coordinator error"
                    );
                }
                let record = wf_agent::build_agent_execution(&entity).await;
                ctx.state_manager.persist_agent(&record).await;
            }
            ctx.release_managed_backends_for(agent_loop_id.as_str())
                .await;
            Err(e)
        }
    }
}

/// Run an agent loop in streaming mode. Events (message deltas, tool
/// lifecycle, iteration boundaries, terminal outcome) flow through the
/// returned stream.
pub async fn stream(
    ctx: Arc<ApiContext>,
    params: RunAgentLoopParams,
) -> crate::infra::error::ApiResult<ExecutionEventStream> {
    stream_with_policy(ctx, params, super::StreamDetachPolicy::Cancel).await
}

/// Run a streaming agent loop under an explicit detach policy.
///
/// With [`StreamDetachPolicy::Keep`] the forwarder keeps the engine task alive
/// after the consumer disconnects, so the run completes and its events remain
/// replayable. The caller still owns the returned stream for the lifetime of
/// the SSE connection; dropping it no longer cancels the underlying run.
pub async fn stream_with_policy(
    ctx: Arc<ApiContext>,
    mut params: RunAgentLoopParams,
    policy: super::StreamDetachPolicy,
) -> crate::infra::error::ApiResult<ExecutionEventStream> {
    params.input.message = wf_types::message::sanitize_user_text(&params.input.message);
    params.input.conversation =
        crate::agent::agent_message::normalize_imported_conversation(params.input.conversation);
    if let Some(previous) = params.previous_model.as_deref() {
        params.input.conversation = crate::llm::migrate_history_for_profile_change(
            &ctx,
            &params.input.conversation,
            Some(previous),
            &params.config.model,
        )?;
    }
    gate_agent_config(&ctx, &params.config)?;
    gate_agent_input(&params.input, Some(&params.config))?;
    reject_ephemeral_id_reuse(
        &ctx,
        params.agent_loop_id.as_deref().unwrap_or(""),
        &params.config,
    )
    .await?;
    // Resolve the loop id up front (instead of inside the coordinator) so
    // the host-default approval handler can scope its interaction records
    // to the same execution.
    let agent_loop_id = params
        .agent_loop_id
        .clone()
        .unwrap_or_else(|| wf_types::Id::from(wf_common::generate_id()));
    reject_live_restricted_reuse(&ctx, agent_loop_id.as_str())?;
    let mut coordinator = coordinator_for(&ctx, &params, Some(agent_loop_id.as_str()));
    coordinator = coordinator.with_agent_loop_id(agent_loop_id.clone());
    let engine_stream = coordinator
        .execute_stream(params.config, params.input)
        .await;
    let stream = match policy {
        super::StreamDetachPolicy::Keep => {
            ExecutionEventStream::from_agent_stream_detached(engine_stream)
        }
        super::StreamDetachPolicy::Cancel => ExecutionEventStream::from_agent_stream(engine_stream),
    };
    Ok(stream.with_persist(ctx, agent_loop_id.to_string()))
}

/// Pause a running agent loop (checked between iterations).
pub async fn pause(ctx: &ApiContext, agent_loop_id: &str) -> crate::infra::error::ApiResult<()> {
    let entity = live_entity(ctx, agent_loop_id)?;
    entity.pause().await?;
    Ok(())
}

/// Resume a paused agent loop.
pub async fn resume(ctx: &ApiContext, agent_loop_id: &str) -> crate::infra::error::ApiResult<()> {
    let entity = live_entity(ctx, agent_loop_id)?;
    if entity.is_completed() || entity.is_failed() || entity.is_cancelled() {
        return Err(ApiError::Validation(format!(
            "agent loop {agent_loop_id} is terminal and cannot resume; restore from checkpoint instead"
        )));
    }
    entity.resume().await?;
    Ok(())
}

/// Cancel (stop) a running agent loop.
pub async fn cancel(ctx: &ApiContext, agent_loop_id: &str) -> crate::infra::error::ApiResult<()> {
    let entity = live_entity(ctx, agent_loop_id)?;
    entity.stop().await?;
    Ok(())
}

/// Resume an agent loop from a checkpoint.
///
/// This drives the engine coordinators (`resume_from_checkpoint_with_mode`)
/// over the checkpoints in `ctx.checkpoint_store` (run boundary / interval /
/// hook opt-in checkpoints as well as manual `agent_checkpoint` snapshots,
/// which share the same store and chain).
///
/// - `in_place = false` (default, branch): continues under a fresh execution
///   id linked to the source through the checkpoint lineage (live source
///   registry first, snapshot-restored manager otherwise); the source chain
///   is never mutated.
/// - `in_place = true`: continues under the source execution id; the source
///   execution must be terminal or paused (a live run is rejected), and a
///   caller-preset loop id conflicting with the source is rejected.
///
/// Ownership is checked up front: the checkpoint must be partitioned under
/// `agent_loop_id` in the checkpoint store.
pub async fn status(
    ctx: &ApiContext,
    agent_loop_id: &str,
) -> crate::infra::error::ApiResult<wf_types::ExecutionStatus> {
    let entity = live_entity(ctx, agent_loop_id)?;
    let status: wf_types::ExecutionStatus = entity.state.read().await.status().into();
    Ok(status)
}

/// Append a runtime input to a running agent loop. The input is buffered
/// according to `as_mode` (default follow-up) and injected at the next
/// safe boundary without interrupting the current response.
///
/// `workflow_execution_id` links the audit event to the owning workflow
/// execution when the append targets a nested loop; standalone appends
/// leave it empty so the event keeps `workflow_id` unset.
pub async fn append(
    ctx: &ApiContext,
    agent_loop_id: &str,
    text: String,
    as_mode: Option<&str>,
    source: Option<&str>,
    workflow_execution_id: Option<&str>,
) -> crate::infra::error::ApiResult<()> {
    let entity = live_entity(ctx, agent_loop_id)?;
    if entity.status().is_terminal() {
        return Err(ApiError::Validation(format!(
            "agent loop {agent_loop_id} is terminal and cannot accept appended input"
        )));
    }
    // Audit source label: an allowlist distinguishes the real caller channel;
    // an absent source is attributed to the generic API entry point.
    let source_type = match source {
        Some(s @ ("user" | "cli" | "tui" | "web" | "workflow-console")) => s,
        None => "api",
        Some(other) => {
            return Err(ApiError::Validation(format!(
                "unknown append source: {other}"
            )));
        }
    };
    let mode = match as_mode {
        Some("steering") | Some("steer") => Some(wf_agent::entity::AgentAppendMode::Steering),
        Some("followup") | Some("follow_up") | Some("follow-up") => {
            Some(wf_agent::entity::AgentAppendMode::Followup)
        }
        Some(other) => {
            return Err(ApiError::Validation(format!(
                "unknown append mode: {other}"
            )));
        }
        None => None,
    };
    let resolved = entity
        .append_runtime_input(
            text.clone(),
            mode,
            source_type.to_string(),
            wf_common::now(),
        )
        .await;
    let bus = ctx.event_bus.clone();
    let preview: String = text
        .chars()
        .take(wf_agent::entity::APPEND_PREVIEW_CHARS)
        .collect();
    let now = wf_common::now();
    let workflow_id = workflow_execution_id.map(|id| wf_types::Id::from(id.to_string()));
    let event = wf_types::events::BaseEvent {
        id: wf_common::generate_id(),
        r#type: wf_types::events::EventType::AgentSteeringInjected,
        timestamp: now,
        workflow_id,
        execution_id: Some(wf_types::Id::from(agent_loop_id.to_string())),
        agent_loop_id: Some(wf_types::Id::from(agent_loop_id.to_string())),
        event_name: None,
        metadata: Some({
            let mut m = std::collections::HashMap::new();
            m.insert(
                "mode".to_string(),
                serde_json::Value::String(append_mode_label(resolved)),
            );
            m.insert(
                "text_preview".to_string(),
                serde_json::Value::String(preview),
            );
            m.insert(
                "source_type".to_string(),
                serde_json::Value::String(source_type.to_string()),
            );
            m.insert(
                "input_count".to_string(),
                serde_json::Value::Number(serde_json::Number::from(1)),
            );
            m.insert(
                "submitted_at".to_string(),
                serde_json::Value::Number(serde_json::Number::from(now)),
            );
            if let Some(workflow_execution_id) = workflow_execution_id {
                m.insert(
                    "workflow_execution_id".to_string(),
                    serde_json::Value::String(workflow_execution_id.to_string()),
                );
            }
            m
        }),
    };
    let _ = bus.publish_logged(event, "agent-append");
    Ok(())
}

/// Stable audit label for an append mode.
fn append_mode_label(mode: wf_agent::entity::AgentAppendMode) -> String {
    mode.label().to_string()
}

/// Change the default append mode for subsequent runtime inputs.
pub async fn set_append_mode(
    ctx: &ApiContext,
    agent_loop_id: &str,
    mode: &str,
) -> crate::infra::error::ApiResult<()> {
    let entity = live_entity(ctx, agent_loop_id)?;
    if entity.status().is_terminal() {
        return Err(ApiError::Validation(format!(
            "agent loop {agent_loop_id} is terminal"
        )));
    }
    let mode = match mode {
        "steering" | "steer" => wf_agent::entity::AgentAppendMode::Steering,
        "followup" | "follow_up" | "follow-up" => wf_agent::entity::AgentAppendMode::Followup,
        other => {
            return Err(ApiError::Validation(format!(
                "unknown append mode: {other}"
            )));
        }
    };
    entity.set_append_mode(mode).await;
    Ok(())
}

/// Ephemeral executions never grow a checkpoint chain, so reusing their id
/// for a full or restricted run would suddenly extend an empty chain and
/// confuse the timeline. Promotion starts a new execution with explicit
/// history instead of continuing the ephemeral id; storage read failures
/// fail open so an unrelated subsystem never blocks a new run.
async fn reject_ephemeral_id_reuse(
    ctx: &ApiContext,
    agent_loop_id: &str,
    config: &wf_tools::callback::AgentLoopConfig,
) -> crate::infra::error::ApiResult<()> {
    if agent_loop_id.is_empty() {
        return Ok(());
    }
    if config.temporary_mode == Some(wf_types::agent_execution::TemporaryMode::Ephemeral) {
        return Ok(());
    }
    let previous = ctx
        .storage
        .agent_execution
        .load(agent_loop_id)
        .await
        .ok()
        .flatten()
        .and_then(|record| record.loop_config)
        .and_then(|c| c.temporary_mode);
    if previous == Some(wf_types::agent_execution::TemporaryMode::Ephemeral) {
        return Err(ApiError::Validation(format!(
            "execution {agent_loop_id} was an ephemeral read-only run: start a new execution id with explicit history instead of reusing it"
        )));
    }
    Ok(())
}

/// Reject a full run that reuses the id of a still-running restricted run.
///
/// Restricted runs are promoted by rerunning the same id without the flag,
/// but only *after* the restricted run settles — its terminal entity is what
/// lets the promotion continue the checkpoint chain. Reusing the id while the
/// restricted entity is still live replaces that entity and moves its
/// capacity permit to a second driver, leaving two writers on one chain.
///
/// Unlike the ephemeral guard (which reads persisted history and fails open),
/// this guard reads the live registry: the danger is a concurrent driver, not
/// a stale persisted mode. A terminal restricted entity is allowed through so
/// the documented promotion path still works.
fn reject_live_restricted_reuse(
    ctx: &ApiContext,
    agent_loop_id: &str,
) -> crate::infra::error::ApiResult<()> {
    if agent_loop_id.is_empty() {
        return Ok(());
    }
    let Some(entity) = ctx.agent_loop(agent_loop_id) else {
        return Ok(());
    };
    if entity.status().is_terminal() {
        return Ok(());
    }
    let is_restricted = entity
        .effective_config()
        .and_then(|config| config.temporary_mode)
        == Some(wf_types::agent_execution::TemporaryMode::Restricted);
    if is_restricted {
        return Err(ApiError::Validation(format!(
            "execution {agent_loop_id} is still running as a restricted agent: wait for it to settle before promoting it by rerunning without the flag"
        )));
    }
    Ok(())
}

/// Move all buffered follow-up inputs into the steering buffer.
pub async fn convert_pending_to_steering(
    ctx: &ApiContext,
    agent_loop_id: &str,
) -> crate::infra::error::ApiResult<()> {
    let entity = live_entity(ctx, agent_loop_id)?;
    if entity.status().is_terminal() {
        return Err(ApiError::Validation(format!(
            "agent loop {agent_loop_id} is terminal"
        )));
    }
    entity.convert_pending_to_steering().await;
    Ok(())
}
