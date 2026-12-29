//! Turn queue and events: prompt drain, start, poll and handle.

use futures::StreamExt;

use wf_types::events::ExecutionStreamEvent;

use crate::interactive::{InteractiveController, InteractiveEvent};
use crate::reducer::Phase;
use crate::turn::{TurnKind, TurnParams};

use super::*;

impl InteractiveController {
    /// Reap turn/poll handles that already finished so a stale handle
    /// never reads as a running turn on the next submit.
    pub(crate) fn reap_finished_tasks(&mut self) {
        if self
            .turn_task
            .as_ref()
            .is_some_and(|task| task.is_finished())
        {
            self.turn_task = None;
        }
        if self
            .poll_task
            .as_ref()
            .is_some_and(|task| task.is_finished())
        {
            self.poll_task = None;
        }
    }

    /// Cancel the active turn in place: agent turns POST to the loop
    /// cancel endpoint and settle locally as interrupted; tree turns
    /// POST to the tree cancel endpoint and settle through the normal
    /// tree settle event. No-op when idle.
    pub(crate) fn cancel_active_turn(&mut self) {
        if !self.is_processing() {
            return;
        }
        if self.tree_mode {
            self.spawn_tree_cancel();
            return;
        }
        let loop_id = self.active_agent_loop_id.clone();
        // Invalidate late stream and watcher landings for this turn,
        // stop its tasks, and drop queued blockers with it.
        self.bump_generation();
        self.abort_turn();
        self.blockers.clear();
        self.flush_activity();
        self.flush_stream_tail();
        self.turn_text.clear();
        self.turn_prompt.clear();
        self.footer.state.phase = crate::reducer::Phase::Idle;
        self.terminal_program_status = tui_terminal::terminal::state::ProgramStatusState::Idle;
        self.terminal_program_error = None;
        if !self.graceful {
            self.pending_scroll
                .push(crate::transcript::HistoryLine::new_role(
                    "■ turn cancelled".to_string(),
                    crate::transcript::Role::Warning,
                ));
        }
        self.notify_turn_end(crate::notify::TurnEnd::Interrupted, None);
        self.sync_blocker_view();
        if let Some(loop_id) = loop_id {
            let client = self.client.clone();
            let tx = self.tx.clone();
            tokio::spawn(async move {
                if let Err(err) = client.cancel_agent_loop(&loop_id).await {
                    let _ = tx.send(InteractiveEvent::Notice(format!(
                        "turn cancel failed: {err}"
                    )));
                }
            });
        }
        self.finish_turn();
    }

    /// Whether a turn is currently streaming in this tab.
    pub(crate) fn turn_active(&self) -> bool {
        self.footer.state.phase == Phase::Streaming
    }

    /// Advance to a fresh generation, invalidating every background
    /// result stamped with an older one, and return the new value.
    pub(crate) fn bump_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    /// Whether a landing background result belongs to the current
    /// generation.
    pub(crate) fn is_current_generation(&self, generation: u64) -> bool {
        generation == self.generation
    }

    /// Record an execution this turn owns, in both the controller set
    /// and the watcher filter cell.
    pub(crate) fn register_turn_execution(&mut self, execution_id: &str) {
        if execution_id.is_empty() {
            return;
        }
        self.turn_execution_ids.insert(execution_id.to_string());
        let cell = wf_common::lock::lock_ok(self.interaction_filter.lock());
        let mut cell = cell;
        cell.insert(execution_id.to_string());
    }

    /// Whether an interaction record may be shown or answered here.
    /// A record without an execution id, or arriving before this turn
    /// learned its loop id, passes; once owners are known, foreign
    /// records are refused.
    pub(crate) fn turn_accepts_execution(&self, execution_id: &str) -> bool {
        execution_id.is_empty()
            || self.turn_execution_ids.is_empty()
            || self.turn_execution_ids.contains(execution_id)
    }

    /// Reset turn ownership for a fresh turn: previous loop ids and the
    /// watcher filter start empty, seeded only with the session id so
    /// pre-engine records of this session are not filtered out early.
    pub(crate) fn reset_turn_ownership(&mut self) {
        self.turn_execution_ids.clear();
        {
            let cell = wf_common::lock::lock_ok(self.interaction_filter.lock());
            let mut cell = cell;
            cell.clear();
        }
        let session_id = self.execution_id.clone();
        self.register_turn_execution(&session_id);
    }

    /// Enqueue a blocker in arrival order. Interaction ids are unique
    /// in the queue: a redelivery of an already-queued record is a
    /// no-op. Returns whether the item was added.
    pub(crate) fn enqueue_blocker(&mut self, item: crate::interactive::BlockerItem) -> bool {
        if self
            .blockers
            .iter()
            .any(|existing| existing.interaction_id() == item.interaction_id())
        {
            return false;
        }
        self.blockers.push_back(item);
        true
    }

    /// Mirror the queue head into the footer blocker fields and present
    /// the matching view. An empty queue presents the prompt. This is
    /// the only writer of the footer blocker fields.
    pub(crate) fn sync_blocker_view(&mut self) {
        use crate::footer::FooterView;
        self.footer.approval = None;
        self.footer.question = None;
        self.footer.prompt_update = None;
        match self.blockers.front() {
            None => self.footer.present(FooterView::Prompt),
            Some(crate::interactive::BlockerItem::Approval { view, .. }) => {
                self.footer.approval = Some(view.clone());
                self.footer.present(FooterView::Permission);
            }
            Some(
                crate::interactive::BlockerItem::Question { view, .. }
                | crate::interactive::BlockerItem::PluginDialog { view, .. },
            ) => {
                self.footer.question = Some(view.clone());
                self.footer.present(FooterView::Question);
            }
            Some(crate::interactive::BlockerItem::PromptUpdate { view, .. }) => {
                self.footer.prompt_update = Some(view.clone());
                self.footer.present(FooterView::PromptUpdate);
            }
        }
    }

    /// Whether the queue head is the given interaction.
    pub(crate) fn blocker_head_is(&self, interaction_id: &str) -> bool {
        self.blockers
            .front()
            .is_some_and(|head| head.interaction_id() == interaction_id)
    }

    /// Mark one queued item submitting with its exact answer payload.
    /// Ownership is rechecked here so an item whose execution left this
    /// turn's set is never answered. Returns false when the id is not
    /// queued or no longer owned.
    pub(crate) fn begin_blocker_submit(
        &mut self,
        interaction_id: &str,
        response: serde_json::Value,
    ) -> bool {
        use crate::interactive::{BlockerItem, BlockerState};
        let Some(pos) = self
            .blockers
            .iter()
            .position(|item| item.interaction_id() == interaction_id)
        else {
            return false;
        };
        let accepted = match &self.blockers[pos] {
            BlockerItem::Approval { execution_id, .. }
            | BlockerItem::Question { execution_id, .. }
            | BlockerItem::PromptUpdate { execution_id, .. } => {
                self.turn_accepts_execution(execution_id)
            }
            BlockerItem::PluginDialog { .. } => false,
        };
        if !accepted {
            return false;
        }
        match &mut self.blockers[pos] {
            BlockerItem::Approval { response: slot, .. }
            | BlockerItem::Question { response: slot, .. }
            | BlockerItem::PromptUpdate { response: slot, .. } => {
                *slot = Some(response);
            }
            BlockerItem::PluginDialog { .. } => return false,
        }
        self.blockers[pos].set_state(BlockerState::Submitting);
        true
    }

    /// Post an approval answer through the typed generated client and
    /// report the outcome as a receipt event.
    pub(crate) fn spawn_approval_answer(&self, interaction_id: &str, response: serde_json::Value) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        let id = interaction_id.to_string();
        let body = wf_client::models::RespondBody {
            response_data: Some(response),
            result_data: None,
        };
        tokio::spawn(async move {
            let result = client
                .generated()
                .post_interactions_id_respond(&id, &body)
                .await
                .map_err(wf_client::client::into_typed_client_error)
                .and_then(|e| {
                    wf_client::client::unwrap_generated_envelope::<_, serde_json::Value>(
                        e.into_inner(),
                    )
                });
            let ok = result.is_ok();
            let _ = tx.send(InteractiveEvent::BlockerAnswerSettled {
                interaction_id: id,
                ok,
                error: result.err().map(|err| err.to_string()),
            });
        });
    }

    /// Post a question/prompt-update answer and report the outcome as a
    /// receipt event.
    pub(crate) fn spawn_interaction_answer(
        &self,
        interaction_id: &str,
        response: serde_json::Value,
    ) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        let id = interaction_id.to_string();
        let body = serde_json::json!({"response_data": response});
        tokio::spawn(async move {
            let result = client
                .post_json::<_, serde_json::Value>(
                    &format!("/api/v1/interactions/{id}/respond"),
                    &body,
                )
                .await;
            let ok = result.is_ok();
            let _ = tx.send(InteractiveEvent::BlockerAnswerSettled {
                interaction_id: id,
                ok,
                error: result.err().map(|err| err.to_string()),
            });
        });
    }

    /// Fold one answer receipt into the queue: success pops the item
    /// (applying a remembered approval decision), failure leaves it at
    /// the head in the failed state so the user can retry instead of
    /// the blocker silently vanishing.
    pub(crate) fn settle_blocker_answer(
        &mut self,
        interaction_id: &str,
        ok: bool,
        error: Option<String>,
    ) {
        use crate::interactive::{BlockerItem, BlockerState};
        let Some(pos) = self
            .blockers
            .iter()
            .position(|item| item.interaction_id() == interaction_id)
        else {
            return;
        };
        if ok {
            let item = self.blockers.remove(pos).expect("position checked above");
            if let BlockerItem::Approval {
                view,
                remember: Some(decision),
                ..
            } = &item
            {
                self.remembered.remember(view.request(), *decision);
            }
        } else {
            self.blockers[pos].set_state(BlockerState::Failed);
            self.footer.show_notice(format!(
                "answer failed{} — answer again to retry",
                error
                    .as_deref()
                    .map(|err| format!(": {err}"))
                    .unwrap_or_default()
            ));
        }
        self.sync_blocker_view();
    }

    /// Start the next queued prompt when the active turn finished. The
    /// prompt runs with the session settings snapshotted at submit time;
    /// only prompts queued without a snapshot (legacy paths) fall back to
    /// the settings current at drain time.
    pub(crate) fn drain_prompt_queue(&mut self) {
        let Some(prompt) = self.prompt_queue.pop() else {
            return;
        };
        let text = prompt.text.trim().to_string();
        if text.is_empty() {
            return;
        }
        // The queued snapshot is authoritative: profile and generation
        // were resolved against the session settings at submit time, so
        // a later switch never retargets this prompt. Tree sessions
        // re-enter through the same scheduling point as immediate
        // submits, keeping the session mode.
        if self.tree_mode {
            self.start_tree_turn(text, prompt.profile_id, prompt.generation);
            return;
        }
        self.start_turn(text, None, prompt.profile_id, prompt.generation);
    }

    /// Start an agent turn with the given prompt, seeded with the full
    /// session history. Streams server events into the session channel and
    /// polls pending interactions (approvals/questions) for the turn.
    pub(crate) fn start_turn(
        &mut self,
        prompt: String,
        agent: Option<String>,
        profile_id: Option<String>,
        generation: Option<wf_types::llm::generation::LlmGenerationParams>,
    ) {
        // A previous turn's handles are dead weight from here on: reap
        // finished ones and abort anything still running so its watcher
        // cannot outlive this submission.
        if let Some(task) = self.turn_task.take() {
            task.abort();
        }
        if let Some(task) = self.poll_task.take() {
            task.abort();
        }
        let turn_generation = self.bump_generation();
        self.reset_turn_ownership();
        self.footer.state.phase = Phase::Streaming;
        self.terminal_program_status = tui_terminal::terminal::state::ProgramStatusState::Working;
        self.terminal_program_error = None;
        self.reducer = crate::reducer::SessionReducer::new(self.execution_id.clone());
        self.scroll_cover = 0;
        self.view_scroll = 0;
        self.tail_lag = 0;
        self.scroll_at_top = false;
        self.turn_text.clear();
        self.turn_prompt = prompt.clone();
        self.active_agent_loop_id = None;
        self.note_turn_started();
        self.pacer.clear();
        // A new turn breaks any pending activity group so its summary row
        // lands before the fresh prompt.
        self.flush_activity();

        let tx = self.tx.clone();
        let client = self.client.clone();
        let (staged, staged_attachments) = self.take_staged_for_turn();
        if !staged.is_empty() {
            self.footer.show_notice(format!(
                "sending {} staged image{} with this turn",
                staged.len(),
                if staged.len() == 1 { "" } else { "s" }
            ));
        }
        if !staged_attachments.is_empty() {
            self.footer.show_notice(format!(
                "sending {} staged file{} with this turn",
                staged_attachments.len(),
                if staged_attachments.len() == 1 {
                    ""
                } else {
                    "s"
                }
            ));
        }
        let previous_profile_id = self.last_sent_profile_id.take();
        self.last_sent_profile_id = profile_id.clone();
        let params = TurnParams {
            definition_version: None,
            agent,
            profile_id,
            generation,
            previous_profile_id,
            approve_prefixes: Vec::new(),
            timeout_ms: None,
            context: self.session_context.clone(),
            conversation: self.history.clone(),
            kind: TurnKind::Agent {
                prompt,
                images: staged,
                attachments: staged_attachments,
            },
        };
        let body = params.agent_request_body();

        let task = tokio::spawn(async move {
            match client
                .post_stream(&wf_client::endpoints::agent_cli_stream(), &body)
                .await
            {
                Ok(stream) => {
                    let mut stream = cmd_stream_frames(stream);
                    let mut saw_terminal = false;
                    while let Some(item) = stream.next().await {
                        match item {
                            Ok(event) => {
                                let terminal = matches!(
                                    event,
                                    ExecutionStreamEvent::Completed { .. }
                                        | ExecutionStreamEvent::Failed { .. }
                                        | ExecutionStreamEvent::Interrupted { .. }
                                );
                                saw_terminal |= terminal;
                                if tx
                                    .send(InteractiveEvent::TurnEvent {
                                        generation: turn_generation,
                                        event,
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                                if terminal {
                                    break;
                                }
                            }
                            Err(err) => {
                                let _ = tx.send(InteractiveEvent::TurnEvent {
                                    generation: turn_generation,
                                    event: ExecutionStreamEvent::Failed {
                                        error: err.to_string(),
                                    },
                                });
                                saw_terminal = true;
                                break;
                            }
                        }
                    }
                    // Clean EOF without a terminal frame must still
                    // settle the turn, or the tab streams forever with a
                    // live watcher and a finished stream task.
                    if !saw_terminal {
                        let _ = tx.send(InteractiveEvent::TurnEvent {
                            generation: turn_generation,
                            event: ExecutionStreamEvent::Failed {
                                error: "agent stream ended without a terminal event".to_string(),
                            },
                        });
                    }
                }
                Err(err) => {
                    let _ = tx.send(InteractiveEvent::TurnEvent {
                        generation: turn_generation,
                        event: ExecutionStreamEvent::Failed {
                            error: err.to_string(),
                        },
                    });
                }
            }
        });
        self.turn_task = Some(task);
        self.poll_task = Some(Self::spawn_interaction_poll(
            self.client.clone(),
            self.tx.clone(),
            turn_generation,
            self.interaction_filter.clone(),
        ));
    }

    /// Watch pending server interactions for the active turn and forward
    /// approvals/questions into the session channel. Seen records forward at
    /// most once; aborted with the turn. The shared event-driven watcher
    /// reads the pending list only after an approval announcement or a
    /// reconnect, with backoff while the stream is down.
    pub(crate) fn spawn_interaction_poll(
        client: wf_client::WfClient,
        tx: tokio::sync::mpsc::UnboundedSender<InteractiveEvent>,
        generation: u64,
        execution_filter: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            use wf_cli_shared::run_interaction::{PendingWatchStep, PendingWatcher};
            let mut watcher = PendingWatcher::new(&client).await;
            watcher.set_execution_filter(execution_filter);
            loop {
                match watcher.next_batch(|| tx.is_closed()).await {
                    PendingWatchStep::Stopped => break,
                    PendingWatchStep::Ready(items) => {
                        let mut closed = false;
                        for item in items {
                            let id = item
                                .get("id")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string();
                            if id.is_empty() {
                                continue;
                            }
                            let kind = item
                                .get("interaction_type")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            let execution_id = item
                                .get("execution_id")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string();
                            if kind == "tool_approval" {
                                let request_data =
                                    item.get("request_data").cloned().unwrap_or_default();
                                match serde_json::from_value(request_data) {
                                    Ok(request) => {
                                        if tx
                                            .send(InteractiveEvent::ApprovalRequested {
                                                generation,
                                                execution_id: execution_id.clone(),
                                                interaction_id: id,
                                                request,
                                            })
                                            .is_err()
                                        {
                                            closed = true;
                                            break;
                                        }
                                    }
                                    Err(_) => continue,
                                }
                            } else if kind == "prompt_update" {
                                let request =
                                    item.get("request_data").cloned().unwrap_or(item.clone());
                                if tx
                                    .send(InteractiveEvent::PromptUpdateRequested {
                                        generation,
                                        execution_id: execution_id.clone(),
                                        interaction_id: id,
                                        request,
                                    })
                                    .is_err()
                                {
                                    closed = true;
                                    break;
                                }
                            } else {
                                let request =
                                    item.get("request_data").cloned().unwrap_or(item.clone());
                                if tx
                                    .send(InteractiveEvent::QuestionRequested {
                                        generation,
                                        execution_id,
                                        interaction_id: id,
                                        request,
                                    })
                                    .is_err()
                                {
                                    closed = true;
                                    break;
                                }
                            }
                        }
                        if closed {
                            break;
                        }
                    }
                }
            }
        })
    }

    /// Drain pending session events and update the UI state.
    pub(crate) fn handle_events(&mut self) {
        // Expire the footer notice on every event round so an elapsed
        // notice clears (and repaints via the snapshot digest) without
        // needing an unrelated key or stream event.
        self.footer.set_now(self.now_ms());
        let _ = self.footer.expire_notice();
        while let Ok(event) = self.rx.try_recv() {
            match event {
                InteractiveEvent::ApprovalRequested {
                    generation,
                    execution_id,
                    interaction_id,
                    request,
                } => {
                    if !self.is_current_generation(generation)
                        || !self.turn_accepts_execution(&execution_id)
                    {
                        continue;
                    }
                    let view = crate::approval_overlay::ApprovalView::new(request.clone());
                    let remembered = self.remembered.decision_for(&request);
                    let item = crate::interactive::BlockerItem::Approval {
                        interaction_id: interaction_id.clone(),
                        execution_id,
                        state: crate::interactive::BlockerState::Pending,
                        view,
                        response: None,
                        remember: None,
                    };
                    if !self.enqueue_blocker(item) {
                        continue;
                    }
                    if let Some(decision) = remembered {
                        // Remembered approvals answer immediately, but
                        // through the same receipt-driven submit as a
                        // manual answer: a failed POST leaves the item
                        // visible in the failed state for a manual retry.
                        let answer = if decision {
                            crate::approval_overlay::ApprovalAnswer::approved()
                        } else {
                            crate::approval_overlay::ApprovalAnswer::rejected(
                                "denied by the user (session)",
                            )
                        };
                        let response = answer.into_response_value();
                        if self.begin_blocker_submit(&interaction_id, response.clone()) {
                            self.spawn_approval_answer(&interaction_id, response);
                        }
                    } else {
                        let focus = self.notify_focus();
                        crate::notify::ResolvedNotifications::load().notify_approval(
                            &request.tool_name,
                            request.risk_level.as_deref(),
                            focus,
                        );
                    }
                    if self.blocker_head_is(&interaction_id) {
                        self.note_blocker_opened(
                            tui_terminal::terminal::state::ProgramStatusKind::Permission,
                        );
                    }
                    self.sync_blocker_view();
                }
                InteractiveEvent::QuestionRequested {
                    generation,
                    execution_id,
                    interaction_id,
                    request,
                } => {
                    if !self.is_current_generation(generation)
                        || !self.turn_accepts_execution(&execution_id)
                    {
                        continue;
                    }
                    let view = crate::question_overlay::QuestionView::from_request(
                        interaction_id.clone(),
                        &request,
                    );
                    let item = crate::interactive::BlockerItem::Question {
                        interaction_id: interaction_id.clone(),
                        execution_id,
                        state: crate::interactive::BlockerState::Pending,
                        view,
                        response: None,
                    };
                    if !self.enqueue_blocker(item) {
                        continue;
                    }
                    if self.blocker_head_is(&interaction_id) {
                        self.note_blocker_opened(
                            tui_terminal::terminal::state::ProgramStatusKind::Question,
                        );
                    }
                    self.sync_blocker_view();
                }
                InteractiveEvent::PromptUpdateRequested {
                    generation,
                    execution_id,
                    interaction_id,
                    request,
                } => {
                    if !self.is_current_generation(generation)
                        || !self.turn_accepts_execution(&execution_id)
                    {
                        continue;
                    }
                    let view = crate::prompt_update_overlay::PromptUpdateView::from_request(
                        interaction_id.clone(),
                        &request,
                    );
                    let item = crate::interactive::BlockerItem::PromptUpdate {
                        interaction_id: interaction_id.clone(),
                        execution_id,
                        state: crate::interactive::BlockerState::Pending,
                        view,
                        response: None,
                    };
                    if !self.enqueue_blocker(item) {
                        continue;
                    }
                    if self.blocker_head_is(&interaction_id) {
                        self.note_blocker_opened(
                            tui_terminal::terminal::state::ProgramStatusKind::Question,
                        );
                    }
                    self.sync_blocker_view();
                }
                InteractiveEvent::BlockerAnswerSettled {
                    interaction_id,
                    ok,
                    error,
                } => {
                    self.settle_blocker_answer(&interaction_id, ok, error);
                }
                InteractiveEvent::TurnEvent { generation, event } => {
                    if self.is_current_generation(generation) {
                        self.handle_turn_event(event);
                    }
                }
                InteractiveEvent::TreeTurnDelta {
                    generation,
                    session_id,
                    text,
                } => {
                    if !self.is_current_generation(generation)
                        || self.session_id().is_some_and(|id| id != session_id)
                    {
                        continue;
                    }
                    self.turn_text.push_str(&text);
                    self.pacer.push_text(&text);
                }
                InteractiveEvent::TreeTurnStarted {
                    generation,
                    session_id,
                    turn_id,
                } => {
                    if !self.is_current_generation(generation) {
                        continue;
                    }
                    if self.session_id().is_some_and(|id| id == session_id) {
                        self.tree_turn_id = Some(turn_id);
                    }
                }
                InteractiveEvent::TreeTurnSettled {
                    generation,
                    session_id,
                    outcome,
                } => {
                    if self.is_current_generation(generation) {
                        self.settle_tree_turn(&session_id, outcome);
                    }
                }
                InteractiveEvent::Notice(text) => self.footer.show_notice(text),
                InteractiveEvent::QueuePrompt(prompt) => {
                    self.enqueue_prompt(prompt);
                    self.footer.show_notice(
                        "staged locally (not server buffered): the current turn is still running",
                    );
                }
                InteractiveEvent::NestedTargetsLoaded {
                    execution_id,
                    targets,
                    silent,
                } => {
                    self.apply_nested_targets(execution_id.clone(), targets);
                    if !silent {
                        let rows = self.nested_display_lines(&execution_id);
                        self.pending_scroll.extend(rows);
                    }
                }
                InteractiveEvent::NestedTargetsFailed { error, .. } => {
                    self.footer
                        .show_notice(format!("list nested loops failed: {error}"));
                }
                InteractiveEvent::RecapReady { ticket, text } => {
                    // A late answer never sticks to a newer turn: the
                    // ticket moved on while the side call was in flight.
                    if ticket != self.recap_ticket {
                        continue;
                    }
                    if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
                        self.footer.show_notice(format!("※ recap: {text}"));
                    }
                }
                InteractiveEvent::TitleReady { ticket, text } => {
                    if ticket != self.title_ticket {
                        continue;
                    }
                    if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
                        self.pending_title = Some(text);
                        self.title_fallback = None;
                    } else if self.pending_title.is_none() {
                        // The LLM side call landed empty: fall back to the
                        // truncation captured at request time so the tab
                        // still gets a label.
                        if let Some(fallback) = self.title_fallback.take() {
                            if !fallback.is_empty() {
                                self.pending_title = Some(fallback);
                            }
                        }
                    }
                }
                InteractiveEvent::ClipboardRead { ticket, result } => {
                    self.apply_clipboard_read(ticket, result);
                }
                InteractiveEvent::ToolSpillReady { ticket, result } => {
                    self.apply_tool_spill_ready(ticket, result);
                }
                InteractiveEvent::PanelCandidates { route, payload } => {
                    self.apply_panel_candidates(route, payload);
                }
                InteractiveEvent::PanelFailed { route, error } => {
                    if route == crate::footer::FooterRoute::Mention {
                        // The search slot frees up so the next query can run.
                        self.mention_search_inflight = false;
                    }
                    if self.footer.route == route {
                        self.footer.show_notice(format!("panel failed: {error}"));
                        // A failed mention search still leaves the local
                        // candidates usable, so the panel stays open.
                        if route != crate::footer::FooterRoute::Mention {
                            self.close_panel();
                        }
                    }
                }
                InteractiveEvent::ReplayLoaded {
                    generation,
                    session_id,
                    mut lines,
                    tool_blocks,
                    conversation,
                    has_more,
                    next_before,
                    failed,
                } => {
                    if !self.is_current_generation(generation)
                        || self
                            .footer
                            .state
                            .execution_id
                            .as_deref()
                            .is_some_and(|current| current != session_id)
                    {
                        continue;
                    }
                    if failed {
                        self.pager.fail();
                    } else {
                        self.pager.land_initial(has_more, next_before);
                    }
                    if !conversation.is_empty() {
                        self.history = conversation;
                    }
                    let prompts = user_prompts_from_lines(&lines);
                    if !prompts.is_empty() {
                        self.footer.composer.seed_older(prompts);
                    }
                    self.next_seq = 1;
                    self.assign_seq(&mut lines);
                    self.scrollback = lines;
                    self.register_replay_blocks(tool_blocks, true);
                    let version = self.bump_version();
                    let width = self.last_layout_width;
                    let scrollback = std::mem::take(&mut self.scrollback);
                    self.prep.sync_replace(&scrollback, width, version);
                    self.scrollback = scrollback;
                    self.view_scroll = 0;
                    self.tail_lag = 0;
                    self.scroll_at_top = false;
                    self.rebuild_anchors_from_scrollback();
                }
                InteractiveEvent::ReplayEarlier {
                    generation,
                    session_id,
                    mut lines,
                    tool_blocks,
                    has_more,
                    next_before,
                    failed,
                } => {
                    if !self.is_current_generation(generation)
                        || self
                            .footer
                            .state
                            .execution_id
                            .as_deref()
                            .is_some_and(|current| current != session_id)
                    {
                        continue;
                    }
                    // Newest-to-oldest ordering: prepend the earlier rows
                    // instead of replacing the visible history.
                    if failed {
                        self.pager.fail();
                    } else {
                        self.pager.land_earlier(has_more, next_before);
                    }
                    if !lines.is_empty() {
                        let prompts = user_prompts_from_lines(&lines);
                        if !prompts.is_empty() {
                            self.footer.composer.seed_older(prompts);
                        }
                        let added = lines.len();
                        let first_seq = self.scrollback.first().map(|l| l.seq_no()).unwrap_or(0);
                        if first_seq > added as u64 {
                            let base = first_seq - added as u64;
                            for (idx, line) in lines.iter_mut().enumerate() {
                                line.set_seq_no(base + idx as u64);
                            }
                        } else {
                            self.next_seq = 1;
                            self.assign_seq(&mut lines);
                            let shift_fix = lines
                                .last()
                                .map(|l| l.seq_no())
                                .unwrap_or(0)
                                .wrapping_add(1)
                                .max(1);
                            for line in &mut self.scrollback {
                                if line.seq_no() != 0 {
                                    line.set_seq_no(line.seq_no().wrapping_add(1).max(1));
                                }
                            }
                            self.next_seq = self
                                .scrollback
                                .last()
                                .map(|l| l.seq_no().wrapping_add(1).max(1))
                                .unwrap_or(shift_fix);
                        }
                        let mut merged = lines;
                        merged.extend(std::mem::take(&mut self.scrollback));
                        self.scrollback = merged;
                        self.register_replay_blocks(tool_blocks, false);
                        let version = self.bump_version();
                        let width = self.last_layout_width;
                        let scrollback = std::mem::take(&mut self.scrollback);
                        let shift = self.prep.sync_prepend(&scrollback, added, width, version);
                        self.scrollback = scrollback;
                        // Keep the viewport anchored on the same content: the
                        // older rows pushed it upward, so adjust the scroll by
                        // the new display rows (only relevant while scrolled
                        // into history; the next draw re-clamps).
                        if self.view_scroll > 0 {
                            self.view_scroll = self.view_scroll.saturating_add(shift);
                        }
                        self.scroll_at_top = false;
                        self.rebuild_anchors_from_scrollback();
                    }
                }
            }
        }
        self.poll_stream_frame(false);
        self.settle_scrollback();
        self.pump_mention_search();
    }
}
