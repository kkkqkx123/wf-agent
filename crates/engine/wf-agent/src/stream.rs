use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::sync::mpsc;

use wf_core::event::EventBus;
use wf_types::events::{BaseEvent, EventType};

use crate::error::{AgentError, AgentResult};

/// Event emitted by a streaming agent loop execution.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentStreamEvent {
    IterationStart {
        iteration: u32,
        /// Conversation message count at the iteration boundary (turn
        /// anchor position for trigger conditions and nested-agent input
        /// slicing).
        message_count: usize,
        /// Conversation ledger version at the iteration boundary (turn
        /// anchor version for version-checked write-backs).
        array_version: u64,
    },
    /// Incremental LLM text delta.
    LlmDelta {
        content: String,
    },
    ToolStart {
        tool_call_id: String,
        tool_name: String,
    },
    ToolEnd {
        tool_call_id: String,
        tool_name: String,
        success: bool,
        result: String,
        /// Structured rejection/execution reason extracted from the tool
        /// result when `success` is false; `None` when no reason is
        /// available.
        #[serde(default)]
        error: Option<String>,
        /// Stable machine-readable failure class, the same value the model
        /// sees under `error.code`. `None` on success and on older servers.
        #[serde(default)]
        error_code: Option<String>,
        /// Frontend-facing summary produced alongside the full result.
        #[serde(default)]
        display: Option<wf_types::tool::DisplayPayload>,
        /// Structured background linkage for tools that hand a running
        /// session back instead of blocking.
        #[serde(default)]
        background: Option<wf_types::tool::BackgroundMarker>,
        /// Authoritative spill coordinates from the audit-append point;
        /// `Some` only when the overflow was retained for client fetch.
        #[serde(default)]
        spill_ref: Option<wf_types::tool::ToolSpillRef>,
    },
    IterationEnd {
        iteration: u32,
        /// Conversation message count at the iteration boundary (turn
        /// anchor position; includes the iteration's own messages).
        message_count: usize,
        /// Conversation ledger version at the iteration boundary.
        array_version: u64,
    },
    Completed {
        result: serde_json::Value,
        iterations: u32,
    },
    /// Terminal failure of the run. `error_type` is the structured
    /// classification of the underlying error, so stream consumers can keep
    /// cancel/timeout semantics without parsing the message.
    /// `permanently_failed_tools` names tools whose calls failed
    /// permanently during the run, so a host can tell a broken tool apart
    /// from a plain run failure.
    Failed {
        error: String,
        error_type: wf_types::errors::ErrorType,
        #[serde(default)]
        permanently_failed_tools: Vec<String>,
    },
    Interrupted {
        reason: String,
    },
    /// Incremental reasoning / thinking text delta (e.g. an anthropic
    /// `thinking_delta`). Surfaced distinctly from the assistant answer so
    /// the CLI can render it as a `Thinking:` part.
    ReasoningDelta {
        content: String,
    },
    /// Cumulative token usage + estimated cost for the run. Carried so the
    /// status line can show `tokens · cost` without re-deriving it.
    /// Breakdown fields stay `None` when the provider does not report them.
    Usage {
        prompt_tokens: u32,
        completion_tokens: u32,
        cost: Option<f64>,
        reasoning_tokens: Option<u32>,
        cache_read_tokens: Option<u32>,
        cache_write_tokens: Option<u32>,
        total_tokens: Option<u32>,
    },
    /// A sub-agent (dispatched child agent) started. `id` is the child
    /// execution id. The linkage fields stay `None` when the dispatcher
    /// has no parent-stream observer.
    SubAgentStarted {
        id: String,
        name: String,
        /// Outer tool call that dispatched the child, linking the child
        /// to its host tool card.
        tool_call_id: Option<String>,
        /// Nesting depth of the child (root = 0).
        depth: Option<u32>,
        /// Truncated task preview (prompt first line / workflow id).
        preview: Option<String>,
        /// True when dispatched without waiting (background handle).
        background: bool,
    },
    /// A sub-agent finished (success distinguishes a clean vs failed child).
    SubAgentEnded {
        id: String,
        name: String,
        success: bool,
        /// Outer tool call that dispatched the child, for card correlation.
        tool_call_id: Option<String>,
        /// True when the child was dispatched without waiting.
        background: bool,
    },
    /// Milestone progress of a running sub-agent. Best effort like usage
    /// deltas: renderers update the host card in place.
    SubAgentProgress {
        id: String,
        /// Outer tool call that dispatched the child, for card correlation.
        tool_call_id: Option<String>,
        /// Human-readable activity summary (latest milestone).
        activity: Option<String>,
        /// Cumulative output tokens reported by the child, when known.
        output_tokens: Option<u32>,
        /// Tool calls made by the child so far, when known.
        tool_uses: Option<u32>,
    },
}

/// Async stream of agent loop events (message deltas, tool lifecycle,
/// iteration boundaries and the final outcome).
pub struct AgentEventStream {
    rx: mpsc::Receiver<AgentStreamEvent>,
    /// Handle to the spawned loop task. Dropping the stream aborts the task
    /// so a disconnected consumer stops the loop instead of letting it run
    /// every remaining iteration to completion.
    task: Option<tokio::task::JoinHandle<()>>,
}

impl AgentEventStream {
    pub fn new(rx: mpsc::Receiver<AgentStreamEvent>) -> Self {
        Self { rx, task: None }
    }

    pub(crate) fn with_task(mut self, task: tokio::task::JoinHandle<()>) -> Self {
        self.task = Some(task);
        self
    }
}

impl Drop for AgentEventStream {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl futures::Stream for AgentEventStream {
    type Item = AgentStreamEvent;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.rx).poll_recv(cx)
    }
}

/// Publish an agent stream event onto the shared event bus (best effort).
fn publish_to_bus(event_bus: Option<&EventBus>, agent_loop_id: &str, event: &AgentStreamEvent) {
    let Some(bus) = event_bus else {
        return;
    };
    let event_type = match event {
        AgentStreamEvent::IterationStart { .. } => EventType::AgentIterationStarted,
        AgentStreamEvent::LlmDelta { .. } => EventType::LlmStreamChunk,
        AgentStreamEvent::ToolStart { .. } => EventType::AgentToolExecutionStarted,
        AgentStreamEvent::ToolEnd { .. } => EventType::AgentToolExecutionCompleted,
        AgentStreamEvent::IterationEnd { .. } => EventType::AgentIterationCompleted,
        AgentStreamEvent::Completed { .. } => EventType::AgentCompleted,
        AgentStreamEvent::Failed { .. } => EventType::AgentFailed,
        AgentStreamEvent::Interrupted { .. } => EventType::AgentCancelled,
        // Best-effort bus mirror: reasoning rides the LLM stream channel,
        // usage shares the stream-done slot, and sub-agents reuse the
        // agent lifecycle events (no new wire types just for the mirror).
        AgentStreamEvent::ReasoningDelta { .. } => EventType::LlmStreamChunk,
        AgentStreamEvent::Usage { .. } => EventType::LlmStreamDone,
        AgentStreamEvent::SubAgentStarted { .. } => EventType::AgentStarted,
        AgentStreamEvent::SubAgentEnded { .. } => EventType::AgentCompleted,
        AgentStreamEvent::SubAgentProgress { .. } => EventType::LlmStreamChunk,
    };
    let bus_event = BaseEvent {
        id: wf_common::generate_id(),
        r#type: event_type,
        timestamp: wf_common::now(),
        workflow_id: None,
        execution_id: Some(agent_loop_id.to_string()),
        agent_loop_id: Some(agent_loop_id.to_string()),
        event_name: None,
        metadata: Some(
            serde_json::to_value(event)
                .ok()
                .and_then(|v| {
                    v.as_object()
                        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                })
                .unwrap_or_default(),
        ),
    };
    let _ = bus.publish(bus_event);
}

/// Event sink attached to the iteration coordinator when the agent loop runs
/// in streaming mode. Forwards events into the consumer channel and mirrors
/// them onto the shared event bus.
#[derive(Clone)]
pub struct AgentEventSink {
    tx: mpsc::Sender<AgentStreamEvent>,
    event_bus: Option<Arc<EventBus>>,
}

impl AgentEventSink {
    pub fn new(tx: mpsc::Sender<AgentStreamEvent>, event_bus: Option<Arc<EventBus>>) -> Self {
        Self { tx, event_bus }
    }

    /// Send a structural event (iteration/tool boundaries). A dropped
    /// receiver means the consuming host is gone: the run ends as a
    /// cancellation, not a business failure.
    pub async fn emit(&self, agent_loop_id: &str, event: AgentStreamEvent) -> AgentResult<()> {
        publish_to_bus(self.event_bus.as_deref(), agent_loop_id, &event);
        self.tx
            .send(event)
            .await
            .map_err(|_| AgentError::Cancelled("stream receiver dropped".to_string()))
    }

    /// Send a content delta; a dropped receiver is tolerated (best effort).
    pub async fn emit_quiet(&self, agent_loop_id: &str, event: AgentStreamEvent) {
        publish_to_bus(self.event_bus.as_deref(), agent_loop_id, &event);
        let _ = self.tx.send(event).await;
    }
}
