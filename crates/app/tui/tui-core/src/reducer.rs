//! Event reduction kernel for the wf-tui interactive session views
//! (the footer prompt view and the full-screen screens).
//!
//! `Vec<ExecutionStreamEvent>` → `SessionCommit[] + FooterState` as pure
//! functions. The input is the client↔kernel stream protocol defined in
//! wf-api ([`ExecutionStreamEvent`]); the CLI owns only the output side —
//! the view models ([`SessionCommit`], [`FooterState`]). The reducer is a
//! two-layer design:
//!
//! * [`fold`] — stateless pure function: one batch in, commit sequence +
//!   final footer out (deterministic, snapshot-testable, replay-safe).
//! * [`SessionReducer`] — stateful streaming reducer; `push_batch` drives
//!   the same fold kernel per event and is equivalent to `fold` on the
//!   concatenated stream.
//!
//! No IO, no TTY, no side effects: both layers are pure data transforms
//! over the protocol events, so tests feed synthetic event sequences and
//! snapshot the resulting commits. Engine lifecycle events carry no
//! agent-loop payload for a run and are ignored at the consume site.

use wf_types::events::ExecutionStreamEvent;

/// Grouping key for a commit: `execution_id + iteration + tool_call_id`.
///
/// Tool events carry the tool call id; everything else uses `None`.
/// The interactive session uses the same key to group commits into
/// scrollback blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitGroup {
    pub execution_id: String,
    pub iteration: u32,
    pub tool_call_id: Option<String>,
}

/// One reduced, UI-consumable commit derived from the execution event
/// stream.
///
/// `AssistantText` groups all `LlmDelta` chunks of an iteration (frame
/// batched); tool lifecycle pairs produce `ToolStart`/`ToolEnd`; iteration
/// boundaries and terminal events map one-to-one. `User` is reserved for
/// callers that inject the user message explicitly (the session layer) — it is never
/// derived from events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionCommit {
    /// A user message (injected by the caller; not produced by the reducer).
    User { content: String },
    /// A settled block of assistant text (merged LlmDelta chunks).
    AssistantText { content: String },
    /// A tool call started.
    ToolStart { tool_name: String },
    /// A tool call ended. The duration is a client-side observation
    /// (the protocol does not carry one) and is attached by the consumer.
    /// The result excerpt and error travel with the commit so renderers can
    /// show collapsed previews without re-reading the event stream.
    ToolEnd {
        tool_name: String,
        success: bool,
        result: String,
        error: Option<String>,
    },
    /// An iteration ended (scrollback flush boundary).
    IterationBoundary,
    /// The agent session completed successfully.
    Completed { iterations: u32 },
    /// The agent session failed.
    Failed { error: String },
    /// The agent session was interrupted.
    Interrupted { reason: String },
}

/// Cumulative token usage for a run, surfaced in the status line.
/// Breakdown fields are `None` when the provider did not report them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UsageMeta {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    /// Estimated cost in USD, when the provider reports it.
    pub cost: Option<f64>,
    pub reasoning_tokens: Option<u32>,
    pub cache_read_tokens: Option<u32>,
    pub cache_write_tokens: Option<u32>,
    /// Provider's coherent request total (reasoning and cached tokens
    /// included) when it differs from the plain prompt + completion sum.
    pub total_tokens: Option<u32>,
}

impl UsageMeta {
    /// Coherent token count for context-window math: the provider total
    /// when present, otherwise the prompt + completion sum.
    pub fn used_tokens(&self) -> u64 {
        match self.total_tokens {
            Some(total) => u64::from(total),
            None => u64::from(self.prompt_tokens) + u64::from(self.completion_tokens),
        }
    }

    /// Cache-hit share of the prompt (`None` when the provider reports no
    /// cache figures or the prompt count is zero).
    pub fn cache_hit_rate(&self) -> Option<f64> {
        let read = u64::from(self.cache_read_tokens?);
        let prompt = u64::from(self.prompt_tokens);
        if prompt == 0 {
            return None;
        }
        Some(read as f64 / prompt as f64)
    }

    /// Share of `window` consumed by [`UsageMeta::used_tokens`]
    /// (`None` when the window is unknown or zero).
    pub fn window_fraction(&self, window: Option<u32>) -> Option<f64> {
        let window = u64::from(window.filter(|window| *window > 0)?);
        Some(self.used_tokens() as f64 / window as f64)
    }
}

/// Footer lifecycle phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    /// No active agent work (initial / after completion).
    #[default]
    Idle,
    /// An agent session is streaming.
    Streaming,
}

/// One running sub-agent tracked for the footer panel and keyboard jump
/// targets. `tool_call_id` links the child to its host tool card when the
/// dispatcher reported it; `activity` carries the latest milestone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSubAgent {
    pub id: String,
    pub name: String,
    pub tool_call_id: Option<String>,
    pub activity: Option<String>,
}

/// Pure footer state consumed by the TUI footer prompt view. Maintained
/// incrementally by the reduction pass.
#[derive(Debug, Clone, PartialEq)]
pub struct FooterState {
    pub phase: Phase,
    pub iteration: u32,
    pub active_tools: Vec<String>,
    pub message_count: u32,
    pub last_error: Option<String>,
    /// Cumulative token usage (status line `tokens · cost`).
    pub usage: Option<UsageMeta>,
    /// Number of sub-agents currently running (status line hint).
    pub subagent_count: u32,
    /// Running sub-agents by start order (footer panel + jump targets).
    /// `subagent_count` always equals `subagents.len()`.
    pub subagents: Vec<ActiveSubAgent>,
    /// Observed background shell sessions handed back without waiting, in
    /// completion order. Observer-only: sessions stay server-owned and
    /// details resolve through shell_output or shell_tasks.
    pub background_tasks: Vec<ActiveBackgroundTask>,
}

/// One background shell task observed on the stream, in completion order.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveBackgroundTask {
    pub tool_call_id: String,
    pub tool_name: String,
    pub session_id: String,
}

impl Default for FooterState {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            iteration: 0,
            active_tools: Vec::new(),
            message_count: 0,
            last_error: None,
            usage: None,
            subagent_count: 0,
            subagents: Vec::new(),
            background_tasks: Vec::new(),
        }
    }
}

/// Signature of a protocol event used for idempotent dedup inside one
/// batch: consecutive identical events in the same group are skipped so
/// replay / duplicate delivery never double-commits.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EventSig {
    IterationStarted(u32),
    IterationEnded(u32),
    Text(String),
    ToolStart(String, String),
    ToolEnd(String, String, bool),
    Completed(u32),
    Failed(String),
    Interrupted(String),
    Reasoning,
    Usage,
    SubAgentStart(String, String),
    SubAgentEnd(String, String, bool),
    SubAgentProgress(String),
    Engine,
}

impl EventSig {
    /// Kinds that are deduped when identical and consecutive in a batch.
    fn is_dedupable(&self) -> bool {
        matches!(
            self,
            EventSig::ToolStart(..) | EventSig::ToolEnd(..) | EventSig::IterationEnded(..)
        )
    }
}

impl From<&ExecutionStreamEvent> for EventSig {
    fn from(event: &ExecutionStreamEvent) -> Self {
        match event {
            ExecutionStreamEvent::Engine(_) => EventSig::Engine,
            ExecutionStreamEvent::IterationStart { iteration, .. } => {
                EventSig::IterationStarted(*iteration)
            }
            ExecutionStreamEvent::IterationEnd { iteration, .. } => {
                EventSig::IterationEnded(*iteration)
            }
            ExecutionStreamEvent::LlmDelta { content } => EventSig::Text(content.clone()),
            ExecutionStreamEvent::ToolStart {
                tool_call_id,
                tool_name,
            } => EventSig::ToolStart(tool_call_id.clone(), tool_name.clone()),
            ExecutionStreamEvent::ToolEnd {
                tool_call_id,
                tool_name,
                success,
                ..
            } => EventSig::ToolEnd(tool_call_id.clone(), tool_name.clone(), *success),
            ExecutionStreamEvent::Interrupted { reason } => EventSig::Interrupted(reason.clone()),
            ExecutionStreamEvent::Completed { iterations, .. } => EventSig::Completed(*iterations),
            ExecutionStreamEvent::Failed { error } => EventSig::Failed(error.clone()),
            ExecutionStreamEvent::ReasoningDelta { .. } => EventSig::Reasoning,
            ExecutionStreamEvent::Usage { .. } => EventSig::Usage,
            ExecutionStreamEvent::SubAgentStarted { id, name, .. } => {
                EventSig::SubAgentStart(id.clone(), name.clone())
            }
            ExecutionStreamEvent::SubAgentEnded {
                id, name, success, ..
            } => EventSig::SubAgentEnd(id.clone(), name.clone(), *success),
            ExecutionStreamEvent::SubAgentProgress { id, .. } => {
                EventSig::SubAgentProgress(id.clone())
            }
        }
    }
}

/// Last seen event (group + signature) used for batch-internal dedup.
struct LastEvent {
    group: CommitGroup,
    sig: EventSig,
}

/// Stateful streaming reducer: `execution_id` + event batches → commits and
/// an incrementally maintained [`FooterState`].
pub struct SessionReducer {
    execution_id: String,
    /// Text delta accumulation for the current iteration (flushed on any
    /// non-text event and at batch end).
    pending_text: String,
    last: Option<LastEvent>,
    footer: FooterState,
}

impl SessionReducer {
    pub fn new(execution_id: impl Into<String>) -> Self {
        Self {
            execution_id: execution_id.into(),
            pending_text: String::new(),
            last: None,
            footer: FooterState::default(),
        }
    }

    /// Feed a batch of protocol events; returns the commits produced by
    /// this batch.
    ///
    /// The reduction is idempotent: consecutive duplicate tool /
    /// iteration-boundary events in the same group are skipped and empty
    /// text deltas are ignored. Pending text is flushed at the batch end.
    pub fn push_batch(&mut self, events: &[ExecutionStreamEvent]) -> Vec<SessionCommit> {
        let mut commits = Vec::new();
        for event in events {
            let sig = EventSig::from(event);
            let group = self.group_for(event);
            let duplicate = sig.is_dedupable()
                && self
                    .last
                    .as_ref()
                    .is_some_and(|l| l.group == group && l.sig == sig);
            self.last = Some(LastEvent { group, sig });
            if duplicate {
                continue;
            }
            self.apply(event, &mut commits);
        }
        self.flush_text(&mut commits);
        commits
    }

    /// Snapshot of the current footer state.
    pub fn footer(&self) -> &FooterState {
        &self.footer
    }

    /// Derive the grouping key for an event under the current iteration.
    fn group_for(&self, event: &ExecutionStreamEvent) -> CommitGroup {
        let tool_call_id = match event {
            ExecutionStreamEvent::ToolStart { tool_call_id, .. }
            | ExecutionStreamEvent::ToolEnd { tool_call_id, .. } => Some(tool_call_id.clone()),
            _ => None,
        };
        CommitGroup {
            execution_id: self.execution_id.clone(),
            iteration: self.footer.iteration,
            tool_call_id,
        }
    }

    fn apply(&mut self, event: &ExecutionStreamEvent, commits: &mut Vec<SessionCommit>) {
        match event {
            // Engine lifecycle events carry no execution progress payload
            // for a run; the UI layer ignores them.
            ExecutionStreamEvent::Engine(_) => {}
            ExecutionStreamEvent::IterationStart { iteration, .. } => {
                self.flush_text(commits);
                self.footer.iteration = *iteration;
                self.footer.phase = Phase::Streaming;
            }
            ExecutionStreamEvent::IterationEnd { .. } => {
                self.flush_text(commits);
                commits.push(SessionCommit::IterationBoundary);
            }
            ExecutionStreamEvent::LlmDelta { content } => {
                if content.is_empty() {
                    return;
                }
                self.footer.phase = Phase::Streaming;
                self.pending_text.push_str(content);
            }
            ExecutionStreamEvent::ToolStart { tool_name, .. } => {
                self.flush_text(commits);
                self.footer.phase = Phase::Streaming;
                self.footer.active_tools.push(tool_name.clone());
                commits.push(SessionCommit::ToolStart {
                    tool_name: tool_name.clone(),
                });
            }
            ExecutionStreamEvent::ToolEnd {
                tool_call_id,
                tool_name,
                success,
                result,
                error,
                background,
                ..
            } => {
                self.flush_text(commits);
                if let Some(pos) = self.footer.active_tools.iter().position(|t| t == tool_name) {
                    self.footer.active_tools.remove(pos);
                }
                if *success {
                    if let Some(marker) = background {
                        if marker.is_active() {
                            self.note_background_task(
                                tool_call_id.clone(),
                                tool_name.clone(),
                                marker.session_id.clone(),
                            );
                        }
                    }
                }
                commits.push(SessionCommit::ToolEnd {
                    tool_name: tool_name.clone(),
                    success: *success,
                    result: result.clone(),
                    error: error.clone(),
                });
            }
            ExecutionStreamEvent::Interrupted { reason } => {
                self.footer.last_error = Some(reason.clone());
                self.finish_terminal(
                    commits,
                    SessionCommit::Interrupted {
                        reason: reason.clone(),
                    },
                );
            }
            ExecutionStreamEvent::Completed { iterations, .. } => {
                self.finish_terminal(
                    commits,
                    SessionCommit::Completed {
                        iterations: *iterations,
                    },
                );
            }
            ExecutionStreamEvent::Failed { error } => {
                self.footer.last_error = Some(error.clone());
                self.finish_terminal(
                    commits,
                    SessionCommit::Failed {
                        error: error.clone(),
                    },
                );
            }
            // Reasoning deltas are not assistant text: the UI renders them as
            // a distinct `Thinking:` part, so the reducer only marks the
            // streaming phase and lets the front-end own the rendering.
            ExecutionStreamEvent::ReasoningDelta { .. } => {
                self.footer.phase = Phase::Streaming;
            }
            // Usage replaces the running cumulative snapshot (the engine
            // emits the full tally each time, not a delta).
            ExecutionStreamEvent::Usage {
                prompt_tokens,
                completion_tokens,
                cost,
                reasoning_tokens,
                cache_read_tokens,
                cache_write_tokens,
                total_tokens,
            } => {
                self.footer.usage = Some(UsageMeta {
                    prompt_tokens: *prompt_tokens,
                    completion_tokens: *completion_tokens,
                    cost: *cost,
                    reasoning_tokens: *reasoning_tokens,
                    cache_read_tokens: *cache_read_tokens,
                    cache_write_tokens: *cache_write_tokens,
                    total_tokens: *total_tokens,
                });
            }
            ExecutionStreamEvent::SubAgentStarted {
                id,
                name,
                tool_call_id,
                ..
            } => {
                self.upsert_subagent(id, name, tool_call_id.clone(), None);
            }
            ExecutionStreamEvent::SubAgentEnded { id, .. } => {
                self.remove_subagent(id);
            }
            ExecutionStreamEvent::SubAgentProgress {
                id,
                tool_call_id,
                activity,
                ..
            } => {
                self.note_subagent_progress(id, tool_call_id.clone(), activity.clone());
            }
        }
    }

    /// Track a started sub-agent in start order; a duplicate start for the
    /// same id refreshes its label instead of double-counting.
    fn upsert_subagent(
        &mut self,
        id: &str,
        name: &str,
        tool_call_id: Option<String>,
        activity: Option<String>,
    ) {
        if let Some(existing) = self.footer.subagents.iter_mut().find(|s| s.id == id) {
            existing.name = name.to_string();
            if tool_call_id.is_some() {
                existing.tool_call_id = tool_call_id;
            }
            if activity.is_some() {
                existing.activity = activity;
            }
        } else {
            self.footer.subagents.push(ActiveSubAgent {
                id: id.to_string(),
                name: name.to_string(),
                tool_call_id,
                activity,
            });
        }
        self.sync_subagent_count();
    }

    /// Drop a finished sub-agent; unknown ids are ignored so duplicate or
    /// reordered delivery never drives the count negative.
    fn remove_subagent(&mut self, id: &str) {
        self.footer.subagents.retain(|s| s.id != id);
        self.sync_subagent_count();
    }

    /// Update the latest milestone of a running sub-agent. Progress for an
    /// unknown id still records a row (name falls back to the id) so a
    /// missed start never loses the activity.
    fn note_subagent_progress(
        &mut self,
        id: &str,
        tool_call_id: Option<String>,
        activity: Option<String>,
    ) {
        if let Some(existing) = self.footer.subagents.iter_mut().find(|s| s.id == id) {
            if tool_call_id.is_some() {
                existing.tool_call_id = tool_call_id;
            }
            if activity.is_some() {
                existing.activity = activity;
            }
        } else {
            self.footer.subagents.push(ActiveSubAgent {
                id: id.to_string(),
                name: id.to_string(),
                tool_call_id,
                activity,
            });
        }
        self.sync_subagent_count();
    }

    fn sync_subagent_count(&mut self) {
        self.footer.subagent_count = self.footer.subagents.len() as u32;
    }

    /// Track an observed background handoff in completion order; a duplicate
    /// session id refreshes its tool linkage instead of double-counting.
    /// Bounded so long runs cannot grow the footer without limit; the oldest
    /// entry is dropped when full.
    fn note_background_task(
        &mut self,
        tool_call_id: String,
        tool_name: String,
        session_id: String,
    ) {
        if let Some(existing) = self
            .footer
            .background_tasks
            .iter_mut()
            .find(|task| task.session_id == session_id)
        {
            existing.tool_call_id = tool_call_id;
            existing.tool_name = tool_name;
        } else {
            if self.footer.background_tasks.len() >= wf_types::tool::MAX_OBSERVED_BACKGROUND_TASKS {
                self.footer.background_tasks.remove(0);
            }
            self.footer.background_tasks.push(ActiveBackgroundTask {
                tool_call_id,
                tool_name,
                session_id,
            });
        }
    }

    /// Close the current turn: flush pending text, return to Idle, emit the
    /// terminal commit.
    fn finish_terminal(&mut self, commits: &mut Vec<SessionCommit>, terminal: SessionCommit) {
        self.flush_text(commits);
        self.footer.phase = Phase::Idle;
        commits.push(terminal);
    }

    fn flush_text(&mut self, commits: &mut Vec<SessionCommit>) {
        if !self.pending_text.is_empty() {
            let content = std::mem::take(&mut self.pending_text);
            self.footer.message_count += 1;
            commits.push(SessionCommit::AssistantText { content });
        }
    }
}

/// Pure fold: one batch in, commit sequence + final footer out. Equivalent
/// to driving a single [`SessionReducer`] over the whole batch.
pub fn fold(
    events: &[ExecutionStreamEvent],
    execution_id: impl Into<String>,
) -> (Vec<SessionCommit>, FooterState) {
    let mut reducer = SessionReducer::new(execution_id);
    let commits = reducer.push_batch(events);
    (commits, reducer.footer().clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delta(text: &str) -> ExecutionStreamEvent {
        ExecutionStreamEvent::LlmDelta {
            content: text.to_string(),
        }
    }

    fn it_start(index: u32) -> ExecutionStreamEvent {
        ExecutionStreamEvent::IterationStart {
            iteration: index,
            message_count: 0,
            array_version: 0,
        }
    }

    fn it_end(index: u32) -> ExecutionStreamEvent {
        ExecutionStreamEvent::IterationEnd {
            iteration: index,
            message_count: 0,
            array_version: 0,
        }
    }

    fn t_start(id: &str, name: &str) -> ExecutionStreamEvent {
        ExecutionStreamEvent::ToolStart {
            tool_call_id: id.to_string(),
            tool_name: name.to_string(),
        }
    }

    fn t_end(id: &str, name: &str, ok: bool) -> ExecutionStreamEvent {
        ExecutionStreamEvent::ToolEnd {
            tool_call_id: id.to_string(),
            tool_name: name.to_string(),
            success: ok,
            result: String::new(),
            error: None,
            error_code: None,
            display: None,
            background: None,
            spill_ref: None,
        }
    }

    fn t_end_with_output(id: &str, name: &str, result: &str) -> ExecutionStreamEvent {
        ExecutionStreamEvent::ToolEnd {
            tool_call_id: id.to_string(),
            tool_name: name.to_string(),
            success: true,
            result: result.to_string(),
            error: None,
            error_code: None,
            display: None,
            background: None,
            spill_ref: None,
        }
    }

    fn completed(iterations: u32) -> ExecutionStreamEvent {
        ExecutionStreamEvent::Completed {
            result: serde_json::Value::Null,
            iterations,
        }
    }

    #[test]
    fn empty_batch_yields_no_commits_and_idle_footer() {
        let (commits, footer) = fold(&[], "exec-1");
        assert!(commits.is_empty());
        assert_eq!(footer, FooterState::default());
        assert_eq!(footer.phase, Phase::Idle);
    }

    #[test]
    fn consecutive_text_deltas_merge_into_one_assistant_commit() {
        let events = vec![delta("hello "), delta("world"), delta("!")];
        let (commits, footer) = fold(&events, "exec-1");
        assert_eq!(
            commits,
            vec![SessionCommit::AssistantText {
                content: "hello world!".to_string(),
            }]
        );
        assert_eq!(footer.message_count, 1);
        assert_eq!(footer.phase, Phase::Streaming);
    }

    #[test]
    fn text_deltas_accumulate_across_batches_per_iteration() {
        let mut reducer = SessionReducer::new("exec-1");
        let c1 = reducer.push_batch(&[delta("part "), delta("one")]);
        assert_eq!(
            c1,
            vec![SessionCommit::AssistantText {
                content: "part one".to_string(),
            }]
        );
        let c2 = reducer.push_batch(&[delta("two")]);
        assert_eq!(
            c2,
            vec![SessionCommit::AssistantText {
                content: "two".to_string(),
            }]
        );
        assert_eq!(reducer.footer().message_count, 2);
    }

    #[test]
    fn empty_text_delta_is_skipped() {
        let (commits, _footer) = fold(&[delta(""), delta("x")], "exec-1");
        assert_eq!(
            commits,
            vec![SessionCommit::AssistantText {
                content: "x".to_string(),
            }]
        );
    }

    #[test]
    fn iteration_start_updates_footer_and_flushes_previous_text() {
        let events = vec![delta("old"), it_start(2), delta("new")];
        let (commits, footer) = fold(&events, "exec-1");
        assert_eq!(
            commits,
            vec![
                SessionCommit::AssistantText {
                    content: "old".to_string(),
                },
                SessionCommit::AssistantText {
                    content: "new".to_string(),
                },
            ]
        );
        assert_eq!(footer.iteration, 2);
        assert_eq!(footer.phase, Phase::Streaming);
        assert_eq!(footer.message_count, 2);
    }

    #[test]
    fn iteration_ended_emits_boundary_and_flushes_text() {
        let events = vec![delta("text"), it_end(1)];
        let (commits, _footer) = fold(&events, "exec-1");
        assert_eq!(
            commits,
            vec![
                SessionCommit::AssistantText {
                    content: "text".to_string(),
                },
                SessionCommit::IterationBoundary,
            ]
        );
    }

    #[test]
    fn tool_lifecycle_pairs_update_active_tools() {
        let events = vec![
            t_start("t1", "bash"),
            t_start("t2", "read_file"),
            t_end("t1", "bash", true),
            t_end("t2", "read_file", false),
        ];
        let (commits, footer) = fold(&events, "exec-1");
        assert_eq!(
            commits,
            vec![
                SessionCommit::ToolStart {
                    tool_name: "bash".to_string(),
                },
                SessionCommit::ToolStart {
                    tool_name: "read_file".to_string(),
                },
                SessionCommit::ToolEnd {
                    tool_name: "bash".to_string(),
                    success: true,
                    result: String::new(),
                    error: None,
                },
                SessionCommit::ToolEnd {
                    tool_name: "read_file".to_string(),
                    success: false,
                    result: String::new(),
                    error: None,
                },
            ]
        );
        assert!(footer.active_tools.is_empty());
    }

    #[test]
    fn tool_start_marks_streaming_and_active_until_end() {
        let mut reducer = SessionReducer::new("exec-1");
        reducer.push_batch(&[t_start("t1", "bash")]);
        assert_eq!(reducer.footer().active_tools, vec!["bash"]);
        assert_eq!(reducer.footer().phase, Phase::Streaming);
        reducer.push_batch(&[t_end("t1", "bash", true)]);
        assert!(reducer.footer().active_tools.is_empty());
    }

    #[test]
    fn duplicate_consecutive_tool_events_are_deduped() {
        let events = vec![
            t_start("t1", "bash"),
            t_start("t1", "bash"), // duplicate delivery
            t_end("t1", "bash", true),
            t_end("t1", "bash", true), // duplicate delivery
        ];
        let (commits, _footer) = fold(&events, "exec-1");
        assert_eq!(
            commits,
            vec![
                SessionCommit::ToolStart {
                    tool_name: "bash".to_string(),
                },
                SessionCommit::ToolEnd {
                    tool_name: "bash".to_string(),
                    success: true,
                    result: String::new(),
                    error: None,
                },
            ]
        );
    }

    #[test]
    fn different_tool_ids_are_not_deduped() {
        let events = vec![
            t_start("t1", "bash"),
            t_start("t2", "bash"),
            t_end("t1", "bash", true),
            t_end("t2", "bash", true),
        ];
        let (commits, _footer) = fold(&events, "exec-1");
        assert_eq!(commits.len(), 4);
    }

    #[test]
    fn tool_end_commit_carries_result_and_error() {
        let failed = ExecutionStreamEvent::ToolEnd {
            tool_call_id: "t9".to_string(),
            tool_name: "write_file".to_string(),
            success: false,
            result: "partial output".to_string(),
            error: Some("permission denied".to_string()),
            error_code: None,
            display: None,
            background: None,
            spill_ref: None,
        };
        let (commits, _) = fold(&[failed], "exec-1");
        assert_eq!(
            commits,
            vec![SessionCommit::ToolEnd {
                tool_name: "write_file".to_string(),
                success: false,
                result: "partial output".to_string(),
                error: Some("permission denied".to_string()),
            }]
        );

        let ok = t_end_with_output("t1", "bash", "line one\nline two");
        let (commits, _) = fold(&[ok], "exec-1");
        assert!(commits.iter().any(|c| matches!(
            c,
            SessionCommit::ToolEnd { result, .. } if result == "line one\nline two"
        )));
    }

    #[test]
    fn duplicate_iteration_boundaries_are_deduped() {
        let events = vec![it_end(1), it_end(1)];
        let (commits, _footer) = fold(&events, "exec-1");
        assert_eq!(commits, vec![SessionCommit::IterationBoundary]);
    }

    #[test]
    fn completed_returns_footer_to_idle() {
        let events = vec![delta("done"), completed(3)];
        let (commits, footer) = fold(&events, "exec-1");
        assert_eq!(
            commits,
            vec![
                SessionCommit::AssistantText {
                    content: "done".to_string(),
                },
                SessionCommit::Completed { iterations: 3 },
            ]
        );
        assert_eq!(footer.phase, Phase::Idle);
        assert_eq!(footer.iteration, 0);
    }

    #[test]
    fn failed_records_last_error_and_returns_to_idle() {
        let events = vec![
            delta("oops"),
            ExecutionStreamEvent::Failed {
                error: "boom".to_string(),
            },
        ];
        let (commits, footer) = fold(&events, "exec-1");
        assert_eq!(
            commits,
            vec![
                SessionCommit::AssistantText {
                    content: "oops".to_string(),
                },
                SessionCommit::Failed {
                    error: "boom".to_string(),
                },
            ]
        );
        assert_eq!(footer.phase, Phase::Idle);
        assert_eq!(footer.last_error.as_deref(), Some("boom"));
    }

    #[test]
    fn interrupted_records_reason_and_returns_to_idle() {
        let events = vec![ExecutionStreamEvent::Interrupted {
            reason: "user".to_string(),
        }];
        let (commits, footer) = fold(&events, "exec-1");
        assert_eq!(
            commits,
            vec![SessionCommit::Interrupted {
                reason: "user".to_string(),
            }]
        );
        assert_eq!(footer.phase, Phase::Idle);
        assert_eq!(footer.last_error.as_deref(), Some("user"));
    }

    #[test]
    fn engine_lifecycle_events_are_ignored_by_the_reducer() {
        let engine = ExecutionStreamEvent::Engine(wf_types::events::BaseEvent {
            id: wf_types::Id::new(),
            r#type: wf_types::events::EventType::Heartbeat,
            timestamp: wf_common::now(),
            event_name: None,
            workflow_id: None,
            execution_id: None,
            agent_loop_id: None,
            metadata: None,
        });
        let (commits, _footer) = fold(&[engine, delta("x")], "exec-1");
        assert_eq!(
            commits,
            vec![SessionCommit::AssistantText {
                content: "x".to_string(),
            }]
        );
    }

    #[test]
    fn out_of_order_events_produce_deterministic_commit_sequence() {
        // Interleaved tool/iteration events: each non-text event flushes the
        // pending text, so the commit sequence matches arrival order.
        let events = vec![
            delta("a"),
            t_start("t1", "bash"),
            delta("b"),
            it_end(1),
            t_end("t1", "bash", true),
        ];
        let (commits, footer) = fold(&events, "exec-1");
        assert_eq!(
            commits,
            vec![
                SessionCommit::AssistantText {
                    content: "a".to_string(),
                },
                SessionCommit::ToolStart {
                    tool_name: "bash".to_string(),
                },
                SessionCommit::AssistantText {
                    content: "b".to_string(),
                },
                SessionCommit::IterationBoundary,
                SessionCommit::ToolEnd {
                    tool_name: "bash".to_string(),
                    success: true,
                    result: String::new(),
                    error: None,
                },
            ]
        );
        assert_eq!(footer.message_count, 2);
    }

    #[test]
    fn fold_and_streaming_reducer_agree_on_the_same_stream() {
        let events = vec![
            it_start(1),
            delta("hello"),
            t_start("t1", "bash"),
            t_end("t1", "bash", true),
            it_end(1),
            completed(1),
        ];
        let (fold_commits, fold_footer) = fold(&events, "exec-1");

        let mut reducer = SessionReducer::new("exec-1");
        let mut stream_commits = Vec::new();
        for event in &events {
            stream_commits.extend(reducer.push_batch(std::slice::from_ref(event)));
        }
        assert_eq!(stream_commits, fold_commits);
        assert_eq!(reducer.footer(), &fold_footer);
    }

    #[test]
    fn usage_replaces_the_running_snapshot_with_breakdown() {
        let first = ExecutionStreamEvent::Usage {
            prompt_tokens: 100,
            completion_tokens: 20,
            cost: None,
            reasoning_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            total_tokens: None,
        };
        let second = ExecutionStreamEvent::Usage {
            prompt_tokens: 1_000,
            completion_tokens: 250,
            cost: Some(0.0012),
            reasoning_tokens: Some(50),
            cache_read_tokens: Some(800),
            cache_write_tokens: Some(100),
            total_tokens: Some(1_400),
        };
        let (_, footer) = fold(&[first, second], "exec-1");
        let usage = footer.usage.expect("usage snapshot recorded");
        assert_eq!(usage.prompt_tokens, 1_000);
        assert_eq!(usage.completion_tokens, 250);
        assert_eq!(usage.cost, Some(0.0012));
        assert_eq!(usage.reasoning_tokens, Some(50));
        assert_eq!(usage.cache_read_tokens, Some(800));
        assert_eq!(usage.cache_write_tokens, Some(100));
        assert_eq!(usage.total_tokens, Some(1_400));
        assert_eq!(usage.used_tokens(), 1_400);
        assert!((usage.cache_hit_rate().unwrap_or(0.0) - 0.8).abs() < f64::EPSILON);
        assert!((usage.window_fraction(Some(10_000)).unwrap_or(0.0) - 0.14).abs() < 1e-9);
        assert_eq!(usage.window_fraction(None), None);
        assert_eq!(usage.window_fraction(Some(0)), None);
    }

    #[test]
    fn usage_without_total_falls_back_to_the_plain_sum() {
        let event = ExecutionStreamEvent::Usage {
            prompt_tokens: 100,
            completion_tokens: 20,
            cost: None,
            reasoning_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            total_tokens: None,
        };
        let (_, footer) = fold(&[event], "exec-1");
        let usage = footer.usage.expect("usage snapshot recorded");
        assert_eq!(usage.used_tokens(), 120);
        assert_eq!(usage.cache_hit_rate(), None);
    }

    #[test]
    fn background_tool_end_tracks_aggregate_without_double_count() {
        let first = ExecutionStreamEvent::ToolEnd {
            tool_call_id: "t1".to_string(),
            tool_name: "backend_shell".to_string(),
            success: true,
            result: String::new(),
            error: None,
            error_code: None,
            display: None,
            background: Some(wf_types::tool::BackgroundMarker {
                session_id: "sess-1".to_string(),
                backgrounded: true,
            }),
            spill_ref: None,
        };
        let second = ExecutionStreamEvent::ToolEnd {
            tool_call_id: "t2".to_string(),
            tool_name: "shell_wait".to_string(),
            success: true,
            result: String::new(),
            error: None,
            error_code: None,
            display: None,
            background: Some(wf_types::tool::BackgroundMarker {
                session_id: "sess-2".to_string(),
                backgrounded: true,
            }),
            spill_ref: None,
        };
        let (_, footer) = fold(&[first.clone(), second], "exec-1");
        assert_eq!(footer.background_tasks.len(), 2);
        assert_eq!(footer.background_tasks[0].session_id, "sess-1");
        let repeat = ExecutionStreamEvent::ToolEnd {
            tool_call_id: "t9".to_string(),
            tool_name: "shell_background".to_string(),
            success: true,
            result: String::new(),
            error: None,
            error_code: None,
            display: None,
            background: Some(wf_types::tool::BackgroundMarker {
                session_id: "sess-1".to_string(),
                backgrounded: true,
            }),
            spill_ref: None,
        };
        let (_, footer) = fold(&[first, repeat], "exec-1");
        assert_eq!(footer.background_tasks.len(), 1);
        let failed = ExecutionStreamEvent::ToolEnd {
            tool_call_id: "t3".to_string(),
            tool_name: "backend_shell".to_string(),
            success: false,
            result: String::new(),
            error: Some("boom".to_string()),
            error_code: None,
            display: None,
            background: Some(wf_types::tool::BackgroundMarker {
                session_id: "sess-3".to_string(),
                backgrounded: true,
            }),
            spill_ref: None,
        };
        let (_, footer) = fold(&[failed], "exec-1");
        assert!(footer.background_tasks.is_empty());
    }
}
