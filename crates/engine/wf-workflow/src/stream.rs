//! Unified execution stream: a read-only projection over the event bus.
//!
//! The execution still advances under the coordinator; subscribers only
//! observe. Every [`BaseEvent`] maps into one of three payload kinds plus
//! the debug kind, so consumers follow one sequence instead of stitching
//! node, branch, trigger and interaction events by hand. Large payloads are
//! cropped through the shared checkpoint cap, the final output semantics
//! stay untouched, and nothing here writes audit records or checkpoints.

use std::collections::{HashSet, VecDeque};

use wf_core::event::Subscription;
use wf_core::EventBus;
use wf_types::events::{BaseEvent, EventType};

/// Projected stream kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkflowStreamKind {
    /// Node or execution lifecycle step (started, completed, failed,
    /// fork/branch/join/subgraph progress, workflow start/finish).
    NodeUpdate,
    /// Business state movement (variable or message changes).
    StateValue,
    /// Processor metadata that never enters the variable table
    /// (custom node events, tool and model activity, everything else
    /// observable that fits neither lifecycle nor state).
    Custom,
    /// Debug-mode breakpoint hit or debug resume. Only produced while
    /// debug breakpoints are armed; deployments never emit it.
    Debug,
}

/// One projected stream row.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowStreamEvent {
    pub kind: WorkflowStreamKind,
    pub execution_id: Option<String>,
    pub node_id: Option<String>,
    pub node_type: Option<String>,
    /// Present on completed/failed node updates; absent on starts.
    pub success: Option<bool>,
    /// Cropped copy of the lifecycle metadata or the custom payload.
    /// Large values are replaced by the shared truncation marker.
    pub summary: Option<serde_json::Value>,
    /// Custom event name for [`WorkflowStreamKind::Custom`].
    pub custom_name: Option<String>,
    /// Debug position label (`before` / `after`) for
    /// [`WorkflowStreamKind::Debug`].
    pub debug_position: Option<String>,
    pub timestamp: i64,
}

/// Subscribe filter: full flow when empty, scoped flow when set.
#[derive(Debug, Clone, Default)]
pub struct WorkflowStreamFilter {
    pub execution_id: Option<String>,
    pub node_ids: Option<HashSet<String>>,
    pub kinds: Option<HashSet<WorkflowStreamKind>>,
    /// Second gate on top of the debug-mode production gate. Deployments
    /// emit no debug events either way; debug runs keep them only when set.
    pub include_debug: bool,
}

impl WorkflowStreamFilter {
    /// Match everything, including debug rows.
    pub fn all() -> Self {
        Self {
            execution_id: None,
            node_ids: None,
            kinds: None,
            include_debug: true,
        }
    }

    /// Match one execution only.
    pub fn for_execution(execution_id: impl Into<String>) -> Self {
        Self {
            execution_id: Some(execution_id.into()),
            node_ids: None,
            kinds: None,
            include_debug: true,
        }
    }

    /// Keep only rows for the given nodes. Rows without a node id never
    /// match a node-scoped filter.
    pub fn with_nodes(mut self, node_ids: HashSet<String>) -> Self {
        self.node_ids = Some(node_ids);
        self
    }

    /// Keep only the given kinds.
    pub fn with_kinds(mut self, kinds: HashSet<WorkflowStreamKind>) -> Self {
        self.kinds = Some(kinds);
        self
    }

    /// Drop debug rows even on debug runs.
    pub fn without_debug(mut self) -> Self {
        self.include_debug = false;
        self
    }

    /// Whether a projected row passes.
    pub fn matches(&self, event: &WorkflowStreamEvent) -> bool {
        if event.kind == WorkflowStreamKind::Debug && !self.include_debug {
            return false;
        }
        if let Some(ref wanted) = self.execution_id {
            if event.execution_id.as_deref() != Some(wanted.as_str()) {
                return false;
            }
        }
        if let Some(ref kinds) = self.kinds {
            if !kinds.contains(&event.kind) {
                return false;
            }
        }
        if let Some(ref nodes) = self.node_ids {
            match event.node_id.as_deref() {
                Some(id) if nodes.contains(id) => {}
                _ => return false,
            }
        }
        true
    }

    /// Project first, then match. Unprojectable events never match.
    pub fn matches_raw(&self, event: &BaseEvent) -> bool {
        match project_event(event) {
            Some(projected) => self.matches(&projected),
            None => false,
        }
    }
}

/// Bounded consumer-side buffer. Slow consumers never block the publisher:
/// once full, the oldest row is dropped and the lag counter grows, so the
/// caller can mark the gap instead of replaying it.
#[derive(Debug, Clone)]
pub struct WorkflowStreamBuffer {
    capacity: usize,
    queue: VecDeque<WorkflowStreamEvent>,
    dropped: u64,
}

impl WorkflowStreamBuffer {
    /// Create a buffer holding at most `capacity` rows. Zero capacity drops
    /// every row and only counts lag.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            queue: VecDeque::new(),
            dropped: 0,
        }
    }

    /// Push one row, dropping the oldest when full.
    pub fn push(&mut self, event: WorkflowStreamEvent) {
        if self.capacity == 0 {
            self.dropped += 1;
            return;
        }
        if self.queue.len() >= self.capacity {
            self.queue.pop_front();
            self.dropped += 1;
        }
        self.queue.push_back(event);
    }

    /// Pop the oldest buffered row.
    pub fn pop(&mut self) -> Option<WorkflowStreamEvent> {
        self.queue.pop_front()
    }

    /// Drain all buffered rows in order.
    pub fn drain(&mut self) -> Vec<WorkflowStreamEvent> {
        self.queue.drain(..).collect()
    }

    /// Record externally skipped rows (for example broadcast lag reported
    /// by the channel) without pushing a placeholder row.
    pub fn mark_skipped(&mut self, count: u64) {
        self.dropped += count;
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Rows dropped so far: buffer overflow plus externally marked skips.
    pub fn dropped_count(&self) -> u64 {
        self.dropped
    }

    /// Whether any row was lost since creation or the last [`clear_lag`].
    pub fn is_lagged(&self) -> bool {
        self.dropped > 0
    }

    /// Forget the lag count; buffered rows stay.
    pub fn clear_lag(&mut self) {
        self.dropped = 0;
    }
}

/// Live subscription: a bus subscription plus its filter and buffer.
///
/// The publisher never waits on this type: [`next`] only awaits the
/// broadcast channel, and overflow is recorded as lag on the buffer.
pub struct WorkflowStreamSubscription {
    subscription: Subscription,
    filter: WorkflowStreamFilter,
    buffer: WorkflowStreamBuffer,
}

impl WorkflowStreamSubscription {
    /// Subscribe to `bus` with `filter`, buffering up to `capacity` rows.
    pub fn new(bus: &EventBus, filter: WorkflowStreamFilter, capacity: usize) -> Self {
        Self {
            subscription: bus.subscribe(),
            filter,
            buffer: WorkflowStreamBuffer::new(capacity),
        }
    }

    /// Replace the filter for subsequent rows.
    pub fn set_filter(&mut self, filter: WorkflowStreamFilter) {
        self.filter = filter;
    }

    pub fn filter(&self) -> &WorkflowStreamFilter {
        &self.filter
    }

    pub fn buffer_len(&self) -> usize {
        self.buffer.len()
    }

    pub fn dropped_count(&self) -> u64 {
        self.buffer.dropped_count()
    }

    pub fn is_lagged(&self) -> bool {
        self.buffer.is_lagged()
    }

    /// Wait for the next matching row, projecting and buffering it first.
    /// Returns `None` only when the channel closes. Broadcast lag is
    /// recorded on the buffer instead of surfacing as an error.
    pub async fn next(&mut self) -> Option<WorkflowStreamEvent> {
        loop {
            match self.subscription.recv().await {
                Ok(raw) => {
                    let Some(projected) = project_event(&raw) else {
                        continue;
                    };
                    if !self.filter.matches(&projected) {
                        continue;
                    }
                    self.buffer.push(projected.clone());
                    return Some(projected);
                }
                Err(wf_core::error::EventError::Lagged(skipped)) => {
                    self.buffer.mark_skipped(skipped);
                    continue;
                }
                Err(_) => return None,
            }
        }
    }

    /// Non-blocking variant of [`next`].
    pub fn try_next(&mut self) -> Option<WorkflowStreamEvent> {
        loop {
            match self.subscription.try_recv() {
                Ok(raw) => {
                    let Some(projected) = project_event(&raw) else {
                        continue;
                    };
                    if !self.filter.matches(&projected) {
                        continue;
                    }
                    self.buffer.push(projected.clone());
                    return Some(projected);
                }
                Err(wf_core::error::EventError::Lagged(skipped)) => {
                    self.buffer.mark_skipped(skipped);
                    continue;
                }
                Err(_) => return None,
            }
        }
    }

    /// Drain buffered rows in order.
    pub fn drain_buffer(&mut self) -> Vec<WorkflowStreamEvent> {
        self.buffer.drain()
    }
}

/// Project one bus event into the unified stream view. Returns `None` only
/// for request-gated or purely internal events that carry no observable
/// flow content; every other event lands in exactly one kind.
pub fn project_event(event: &BaseEvent) -> Option<WorkflowStreamEvent> {
    let metadata = event.metadata.clone();
    let capped_summary = metadata.as_ref().map(|m| {
        let value =
            serde_json::Value::Object(m.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
        wf_types::checkpoint::workflow::cap_node_payload(&value)
    });
    let node_id = metadata
        .as_ref()
        .and_then(|m| m.get("node_id"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let node_type = metadata
        .as_ref()
        .and_then(|m| m.get("node_type"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let execution_id = event.execution_id.clone().map(|id| id.to_string());
    let timestamp = event.timestamp;

    match event.r#type {
        EventType::NodeStarted => Some(WorkflowStreamEvent {
            kind: WorkflowStreamKind::NodeUpdate,
            execution_id,
            node_id,
            node_type,
            success: None,
            summary: capped_summary,
            custom_name: None,
            debug_position: None,
            timestamp,
        }),
        EventType::NodeCompleted => Some(WorkflowStreamEvent {
            kind: WorkflowStreamKind::NodeUpdate,
            execution_id,
            node_id,
            node_type,
            success: Some(true),
            summary: capped_summary,
            custom_name: None,
            debug_position: None,
            timestamp,
        }),
        EventType::NodeFailed | EventType::NodeSkipped => Some(WorkflowStreamEvent {
            kind: WorkflowStreamKind::NodeUpdate,
            execution_id,
            node_id,
            node_type,
            success: Some(matches!(event.r#type, EventType::NodeFailed)),
            summary: capped_summary,
            custom_name: None,
            debug_position: None,
            timestamp,
        }),
        EventType::WorkflowExecutionStarted
        | EventType::WorkflowExecutionCompleted
        | EventType::WorkflowExecutionFailed
        | EventType::WorkflowExecutionPaused
        | EventType::WorkflowExecutionResumed
        | EventType::WorkflowExecutionCancelled
        | EventType::WorkflowExecutionStateChanged
        | EventType::WorkflowExecutionForkStarted
        | EventType::WorkflowExecutionForkCompleted
        | EventType::WorkflowExecutionJoinStarted
        | EventType::WorkflowExecutionJoinConditionMet
        | EventType::WorkflowExecutionJoinCompleted
        | EventType::WorkflowExecutionJoinFailed
        | EventType::WorkflowExecutionCopyStarted
        | EventType::WorkflowExecutionCopyCompleted
        | EventType::ForkStarted
        | EventType::ForkBranchStarted
        | EventType::ForkBranchCompleted
        | EventType::ForkCompleted
        | EventType::SubgraphStarted
        | EventType::SubgraphCompleted
        | EventType::TriggeredSubgraphStarted
        | EventType::TriggeredSubgraphCompleted
        | EventType::TriggeredSubgraphFailed
        | EventType::CheckpointCreated
        | EventType::CheckpointRestored
        | EventType::CheckpointDeleted
        | EventType::CheckpointFailed
        | EventType::AllBranchesCompleted
        | EventType::NodeSyncStarted
        | EventType::NodeSyncCompleted
        | EventType::NodeSyncFailed => Some(WorkflowStreamEvent {
            kind: WorkflowStreamKind::NodeUpdate,
            execution_id,
            node_id,
            node_type,
            success: None,
            summary: capped_summary,
            custom_name: None,
            debug_position: None,
            timestamp,
        }),
        EventType::VariableChanged
        | EventType::WorkflowVariableInjected
        | EventType::MessageAdded
        | EventType::MessageContextUpdated => Some(WorkflowStreamEvent {
            kind: WorkflowStreamKind::StateValue,
            execution_id,
            node_id,
            node_type,
            success: None,
            summary: capped_summary,
            custom_name: None,
            debug_position: None,
            timestamp,
        }),
        EventType::WorkflowDebugBreakpointHit | EventType::WorkflowDebugResumed => {
            let position = metadata
                .as_ref()
                .and_then(|m| m.get("position"))
                .and_then(|v| v.as_str())
                .map(str::to_string);
            Some(WorkflowStreamEvent {
                kind: WorkflowStreamKind::Debug,
                execution_id,
                node_id,
                node_type,
                success: None,
                summary: capped_summary,
                custom_name: None,
                debug_position: position,
                timestamp,
            })
        }
        EventType::NodeCustomEvent => Some(WorkflowStreamEvent {
            kind: WorkflowStreamKind::Custom,
            execution_id,
            node_id,
            node_type,
            success: None,
            summary: capped_summary,
            custom_name: event.event_name.clone(),
            debug_position: None,
            timestamp,
        }),
        // Request-gated or purely internal signals carry no observable flow
        // content; the stream stays a read-only projection of progress.
        EventType::ToolApprovalRequested
        | EventType::FollowupQuestionRequested
        | EventType::ContextCompressionRequested
        | EventType::TimeoutExpired
        | EventType::ExecutionTimeoutExpired
        | EventType::AsyncCompletionTriggered
        | EventType::AsyncCompletionErrorTriggered => None,
        _ => Some(WorkflowStreamEvent {
            kind: WorkflowStreamKind::Custom,
            execution_id,
            node_id,
            node_type,
            success: None,
            summary: capped_summary,
            custom_name: Some(event.r#type.as_str().to_string()),
            debug_position: None,
            timestamp,
        }),
    }
}

/// Project the bus recent-event history through `filter`, newest first as
/// stored. No new storage: this only re-reads the existing bounded ring for
/// lightweight visibility without a checkpoint restore.
pub fn project_recent(
    bus: &EventBus,
    filter: &WorkflowStreamFilter,
    limit: usize,
) -> Vec<WorkflowStreamEvent> {
    bus.recent_events()
        .iter()
        .filter_map(project_event)
        .filter(|row| filter.matches(row))
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::events::EventType;

    fn raw(
        event_type: EventType,
        execution_id: Option<&str>,
        metadata: Option<serde_json::Value>,
    ) -> BaseEvent {
        BaseEvent {
            id: wf_types::Id::from("evt-1"),
            r#type: event_type,
            timestamp: 7,
            event_name: None,
            workflow_id: None,
            execution_id: execution_id.map(wf_types::Id::from),
            agent_loop_id: None,
            metadata: metadata.and_then(|v| {
                v.as_object()
                    .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            }),
        }
    }

    fn node_meta(node_id: &str) -> serde_json::Value {
        serde_json::json!({
            "node_id": node_id,
            "node_type": "SCRIPT",
        })
    }

    #[test]
    fn node_sequence_projects_in_order() {
        let started = raw(EventType::NodeStarted, Some("exec-1"), Some(node_meta("a")));
        let completed = raw(
            EventType::NodeCompleted,
            Some("exec-1"),
            Some(node_meta("a")),
        );
        let first = project_event(&started).expect("started projects");
        let second = project_event(&completed).expect("completed projects");
        assert_eq!(first.kind, WorkflowStreamKind::NodeUpdate);
        assert_eq!(second.kind, WorkflowStreamKind::NodeUpdate);
        assert_eq!(first.success, None);
        assert_eq!(second.success, Some(true));
        assert_eq!(first.node_id.as_deref(), Some("a"));
    }

    #[test]
    fn large_payloads_are_capped() {
        let big = serde_json::json!({
            "node_id": "a",
            "node_type": "SCRIPT",
            "blob": "x".repeat(8192),
        });
        let event = raw(EventType::NodeCompleted, Some("exec-1"), Some(big));
        let projected = project_event(&event).expect("projects");
        let summary = projected.summary.expect("has summary");
        assert_eq!(
            summary.get("truncated").and_then(|v| v.as_bool()),
            Some(true)
        );
    }

    #[test]
    fn full_and_node_filters_agree() {
        let a = project_event(&raw(
            EventType::NodeCompleted,
            Some("exec-1"),
            Some(node_meta("a")),
        ))
        .expect("projects");
        let b = project_event(&raw(
            EventType::NodeCompleted,
            Some("exec-1"),
            Some(node_meta("b")),
        ))
        .expect("projects");
        let full = WorkflowStreamFilter::for_execution("exec-1");
        assert!(full.matches(&a));
        assert!(full.matches(&b));
        let scoped = WorkflowStreamFilter::for_execution("exec-1")
            .with_nodes(HashSet::from(["a".to_string()]));
        assert!(scoped.matches(&a));
        assert!(!scoped.matches(&b));
    }

    #[test]
    fn debug_gate_defaults_and_opt_out() {
        let hit = project_event(&raw(
            EventType::WorkflowDebugBreakpointHit,
            Some("exec-1"),
            Some(serde_json::json!({
                "node_id": "a",
                "position": "before",
            })),
        ))
        .expect("debug projects");
        assert_eq!(hit.kind, WorkflowStreamKind::Debug);
        assert_eq!(hit.debug_position.as_deref(), Some("before"));
        assert!(WorkflowStreamFilter::all().matches(&hit));
        assert!(!WorkflowStreamFilter::all().without_debug().matches(&hit));

        let empty = WorkflowStreamFilter::all().without_debug();
        assert!(!empty.matches_raw(&raw(
            EventType::WorkflowDebugResumed,
            Some("exec-1"),
            Some(serde_json::json!({ "node_id": "a" })),
        )));
    }

    #[test]
    fn buffer_drops_oldest_and_marks_lag() {
        let mut buffer = WorkflowStreamBuffer::new(2);
        for node in ["a", "b", "c"] {
            let row = project_event(&raw(
                EventType::NodeCompleted,
                Some("exec-1"),
                Some(node_meta(node)),
            ))
            .expect("projects");
            buffer.push(row);
        }
        assert_eq!(buffer.len(), 2);
        assert_eq!(buffer.dropped_count(), 1);
        assert!(buffer.is_lagged());
        let rows = buffer.drain();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].node_id.as_deref(), Some("b"));
        assert_eq!(rows[1].node_id.as_deref(), Some("c"));
        buffer.clear_lag();
        assert!(!buffer.is_lagged());
    }

    #[tokio::test]
    async fn recent_history_projects_without_new_storage() {
        let bus = EventBus::new(16);
        let first = raw(EventType::NodeStarted, Some("exec-9"), Some(node_meta("a")));
        let mut with_id = first.clone();
        with_id.id = wf_types::Id::from("evt-a");
        bus.publish(with_id).expect("publish");
        let rows = project_recent(&bus, &WorkflowStreamFilter::all(), 10);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].node_id.as_deref(), Some("a"));
    }
}
