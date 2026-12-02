//! Streamed agent-loop execution: forward lifecycle events to the workflow
//! event bus, aggregate the final result, and map the outcome to a node result.

use futures::StreamExt;
use serde_json::Value;

use wf_agent::{AgentEventStream, AgentStreamEvent};
use wf_execution_shared::context::{NodeExecutionContext, NodeExecutionResult};

use crate::error::WorkflowResult;

/// Drain the agent-loop event stream, republishing each event on the workflow
/// bus and capturing the terminal `Completed`/`Failed` outcome. A `Failed`
/// event is surfaced as an execution error; otherwise the aggregated result and
/// iteration count become the node output.
pub(crate) async fn run_streaming(
    mut stream: AgentEventStream,
    ctx: &NodeExecutionContext,
    agent_loop_id: wf_types::Id,
) -> WorkflowResult<NodeExecutionResult> {
    if ctx
        .node_config
        .as_ref()
        .and_then(|c| c.get("message_outputs"))
        .and_then(|v| v.as_array())
        .is_some_and(|outputs| !outputs.is_empty())
    {
        tracing::warn!(
            node_id = %ctx.node_id,
            "streaming agent loop drops message_outputs write-back; use the blocking path to close the handoff loop"
        );
    }
    let mut final_result = Value::Null;
    let mut iterations = 0u32;
    let mut last_failure: Option<(String, wf_types::errors::ErrorType)> = None;
    while let Some(event) = stream.next().await {
        if let Some(ref bus) = ctx.event_bus {
            let event_type = match &event {
                AgentStreamEvent::LlmDelta { .. } => wf_types::events::EventType::LlmStreamChunk,
                AgentStreamEvent::ToolStart { .. } => {
                    wf_types::events::EventType::AgentToolExecutionStarted
                }
                AgentStreamEvent::ToolEnd { .. } => {
                    wf_types::events::EventType::AgentToolExecutionCompleted
                }
                AgentStreamEvent::IterationStart { .. } => {
                    wf_types::events::EventType::AgentIterationStarted
                }
                AgentStreamEvent::IterationEnd { .. } => {
                    wf_types::events::EventType::AgentIterationCompleted
                }
                AgentStreamEvent::Completed { .. } => wf_types::events::EventType::AgentCompleted,
                AgentStreamEvent::Failed { .. } => wf_types::events::EventType::AgentFailed,
                AgentStreamEvent::Interrupted { .. } => wf_types::events::EventType::AgentCancelled,
                AgentStreamEvent::ReasoningDelta { .. } => {
                    wf_types::events::EventType::LlmStreamChunk
                }
                AgentStreamEvent::Usage { .. } => wf_types::events::EventType::LlmStreamDone,
                AgentStreamEvent::SubAgentStarted { .. } => {
                    wf_types::events::EventType::AgentStarted
                }
                AgentStreamEvent::SubAgentEnded { .. } => {
                    wf_types::events::EventType::AgentCompleted
                }
                AgentStreamEvent::SubAgentProgress { .. } => {
                    wf_types::events::EventType::LlmStreamChunk
                }
            };
            let bus_event = wf_types::events::BaseEvent {
                id: wf_common::generate_id(),
                r#type: event_type,
                timestamp: wf_common::now(),
                workflow_id: Some(ctx.execution_id.clone()),
                execution_id: Some(ctx.execution_id.clone()),
                agent_loop_id: Some(agent_loop_id.to_string()),
                event_name: None,
                metadata: serde_json::to_value(&event).ok().and_then(|v| {
                    v.as_object()
                        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                }),
            };
            bus.publish_logged(
                bus_event,
                &format!("workflow={} agent-loop={}", ctx.execution_id, ctx.node_id),
            )
            .ok();
        }
        match event {
            AgentStreamEvent::Completed {
                result,
                iterations: it,
            } => {
                final_result = result;
                iterations = it;
            }
            AgentStreamEvent::Failed {
                error, error_type, ..
            } => {
                last_failure = Some((error, error_type));
            }
            _ => {}
        }
    }

    if let Some((error, error_type)) = last_failure {
        return Err(crate::error_analysis::agent_failure_node_failure(
            &ctx.node_id,
            error_type,
            error,
        ));
    }

    let mut metadata = std::collections::HashMap::new();
    {
        use wf_execution_shared::context::node_metadata as keys;
        metadata.insert(
            keys::ITERATION_COUNT.to_string(),
            Value::Number(iterations.into()),
        );
        metadata.insert(
            keys::AGENT_LOOP_ID.to_string(),
            Value::String(agent_loop_id.to_string()),
        );
    }
    Ok(NodeExecutionResult {
        output: final_result,
        next_node_ids: Vec::new(),
        metadata,
    })
}
