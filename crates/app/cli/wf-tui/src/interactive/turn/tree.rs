//! Tree turn channel for tree-shaped chat sessions.
//!
//! Tree sessions route composer input through the conversation tree
//! endpoints instead of the agent loop: one short write lands the user
//! node, generation runs detached, and the session stream carries the
//! turn home. Only the transcript path is shared with agent turns (the
//! streaming tail and the settled history rows); approvals, tool blocks
//! and the reducer stay agent-only because tree turns never produce them.

use futures::StreamExt;

use super::super::{InteractiveController, InteractiveEvent, TreeTurnOutcome};
use crate::reducer::Phase;
use crate::transcript::{HistoryLine, Role};

impl InteractiveController {
    /// Whether this tab is bound to a conversation tree. Set by the shell
    /// probe after the tab opens; linear sessions keep the agent path.
    pub(crate) fn set_tree_mode(&mut self, tree: bool) {
        self.tree_mode = tree;
    }

    /// Submit one tree turn: write the user node, then follow the session
    /// stream until the turn settles. The parent defaults to the active
    /// leaf on the server; move the head first to continue another branch.
    pub(crate) fn start_tree_turn(
        &mut self,
        prompt: String,
        profile_id: Option<String>,
        generation: Option<wf_types::llm::generation::LlmGenerationParams>,
    ) {
        self.reap_finished_tasks();
        if self.turn_task.is_some() {
            return;
        }
        if !self.staged_images.is_empty() || !self.staged_attachments.is_empty() {
            self.footer.show_notice(
                "tree turns send text only in this client; staged media kept".to_string(),
            );
            return;
        }
        let Some(session_id) = self.session_id().map(str::to_owned) else {
            self.footer
                .show_notice("tree: no active session for this turn".to_string());
            return;
        };
        let turn_generation = self.bump_generation();
        self.reset_turn_ownership();
        self.footer.state.phase = Phase::Streaming;
        self.terminal_program_status = tui_terminal::terminal::state::ProgramStatusState::Working;
        self.terminal_program_error = None;
        self.turn_text.clear();
        self.turn_prompt = prompt.clone();
        self.active_agent_loop_id = None;
        self.note_turn_started();
        self.pacer.clear();

        let client = self.client.clone();
        let tx = self.tx.clone();
        // The settings snapshot rides every tree turn: sending the
        // profile and generation makes the server update the tree's
        // stored session settings. Callers pass the values resolved at
        // submit time (immediate submits) or enqueue time (queued
        // prompts), never whatever the settings happen to be at drain.
        let mut body = serde_json::json!({ "message": prompt });
        if let Some(profile_id) = &profile_id {
            body["profile_id"] = serde_json::Value::String(profile_id.clone());
        }
        if let Some(generation) = &generation {
            if let Ok(value) = serde_json::to_value(generation.clone()) {
                body["generation"] = value;
            }
        }
        if let Some(profile_id) = profile_id.clone() {
            self.last_sent_profile_id = Some(profile_id);
        }
        let task = tokio::spawn(async move {
            let handle: Result<serde_json::Value, String> = client
                .post_json(&format!("/api/v1/chat/sessions/{session_id}/turns"), &body)
                .await
                .map_err(|err| err.to_string());
            let turn_id = match handle {
                Ok(value) => value
                    .get("turn_id")
                    .and_then(|id| id.as_str())
                    .unwrap_or_default()
                    .to_string(),
                Err(error) => {
                    let _ = tx.send(InteractiveEvent::TreeTurnSettled {
                        generation: turn_generation,
                        session_id: session_id.clone(),
                        outcome: TreeTurnOutcome::Failed(error),
                    });
                    return;
                }
            };
            if turn_id.is_empty() {
                let _ = tx.send(InteractiveEvent::TreeTurnSettled {
                    generation: turn_generation,
                    session_id: session_id.clone(),
                    outcome: TreeTurnOutcome::Failed("turn accepted without a turn id".to_string()),
                });
                return;
            }
            let _ = tx.send(InteractiveEvent::TreeTurnStarted {
                generation: turn_generation,
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
            });
            let _ = tx.send(InteractiveEvent::Notice(
                "tree turn running (leaf moves on settle)".to_string(),
            ));
            let stream = match client
                .get_stream(&wf_client::sse::endpoints::chat_session_stream(&session_id))
                .await
            {
                Ok(stream) => stream,
                Err(error) => {
                    let _ = tx.send(InteractiveEvent::TreeTurnSettled {
                        generation: turn_generation,
                        session_id: session_id.clone(),
                        outcome: TreeTurnOutcome::Failed(error.to_string()),
                    });
                    return;
                }
            };
            let mut stream = Box::pin(stream);
            while let Some(frame) = stream.next().await {
                let Ok(frame) = frame else {
                    break;
                };
                let data = &frame.data;
                let frame_turn = data
                    .get("turn_id")
                    .and_then(|id| id.as_str())
                    .unwrap_or_default();
                if frame_turn != turn_id {
                    continue;
                }
                match frame.event.as_str() {
                    "turn.delta" => {
                        let text = data
                            .get("content")
                            .and_then(|content| content.as_str())
                            .unwrap_or_default();
                        if !text.is_empty() {
                            let _ = tx.send(InteractiveEvent::TreeTurnDelta {
                                generation: turn_generation,
                                session_id: session_id.clone(),
                                text: text.to_string(),
                            });
                        }
                    }
                    "turn.completed" => {
                        let _ = tx.send(InteractiveEvent::TreeTurnSettled {
                            generation: turn_generation,
                            session_id: session_id.clone(),
                            outcome: TreeTurnOutcome::Completed,
                        });
                        return;
                    }
                    "turn.failed" => {
                        let error = data
                            .get("error")
                            .and_then(|error| error.as_str())
                            .unwrap_or("tree turn failed");
                        let _ = tx.send(InteractiveEvent::TreeTurnSettled {
                            generation: turn_generation,
                            session_id: session_id.clone(),
                            outcome: TreeTurnOutcome::Failed(error.to_string()),
                        });
                        return;
                    }
                    "turn.cancelled" => {
                        let _ = tx.send(InteractiveEvent::TreeTurnSettled {
                            generation: turn_generation,
                            session_id: session_id.clone(),
                            outcome: TreeTurnOutcome::Cancelled,
                        });
                        return;
                    }
                    _ => {}
                }
            }
            let _ = tx.send(InteractiveEvent::TreeTurnSettled {
                generation: turn_generation,
                session_id: session_id.clone(),
                outcome: TreeTurnOutcome::Failed(
                    "tree stream ended before the turn settled".to_string(),
                ),
            });
        });
        self.turn_task = Some(task);
    }

    /// Spawn the tree cancel POST from synchronous key handling. The
    /// turn id stays registered across the call: success settles
    /// through the normal settle event, failure only notices so the
    /// user can cancel again.
    pub(crate) fn spawn_tree_cancel(&mut self) {
        let Some(turn_id) = self.tree_turn_id.clone() else {
            return;
        };
        let Some(session_id) = self.session_id().map(str::to_owned) else {
            return;
        };
        let generation = self.generation;
        let client = self.client.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let url = format!("/api/v1/chat/sessions/{session_id}/turns/{turn_id}/cancel");
            match client
                .post_json::<_, serde_json::Value>(&url, &serde_json::json!({}))
                .await
            {
                Ok(_) => {
                    let _ = tx.send(InteractiveEvent::TreeTurnSettled {
                        generation,
                        session_id,
                        outcome: TreeTurnOutcome::Cancelled,
                    });
                }
                Err(err) => {
                    let _ = tx.send(InteractiveEvent::Notice(format!(
                        "tree cancel failed: {err}"
                    )));
                }
            }
        });
    }

    /// Cancel the in-flight tree turn, if any. Aborting the follow task
    /// alone would leave the server generating; the cancel call stops
    /// the driver. The turn id stays in place across the call: a failed
    /// cancel can be retried, and a successful one settles through the
    /// same path as a server-reported cancellation (phase reset,
    /// stream-tail flush, queue drain). A racing terminal frame from
    /// the follow task settles at most once via the active guard.
    pub(crate) async fn cancel_tree_turn(&mut self) {
        let Some(turn_id) = self.tree_turn_id.clone() else {
            return;
        };
        let Some(session_id) = self.session_id().map(str::to_owned) else {
            return;
        };
        let result: Result<serde_json::Value, _> = self
            .client
            .post_json(
                &format!("/api/v1/chat/sessions/{session_id}/turns/{turn_id}/cancel"),
                &serde_json::json!({}),
            )
            .await;
        match result {
            Ok(_) => self.settle_tree_turn(&session_id, TreeTurnOutcome::Cancelled),
            Err(error) => self
                .footer
                .show_notice(format!("tree cancel failed: {error}")),
        }
    }

    /// Settle a finished tree turn into the transcript. Text already
    /// arrived through deltas; the failed path keeps the question row the
    /// composer echoed and reports the error beside it.
    pub(crate) fn settle_tree_turn(&mut self, session_id: &str, outcome: TreeTurnOutcome) {
        if self.session_id().is_some_and(|id| id != session_id) {
            return;
        }
        // A settle racing a local cancel (or arriving after the turn
        // already finished) must not replay the terminal rows: only a
        // streaming turn settles.
        if !self.turn_active() {
            return;
        }
        self.tree_turn_id = None;
        match outcome {
            TreeTurnOutcome::Completed => {
                self.terminal_program_status =
                    tui_terminal::terminal::state::ProgramStatusState::Done;
                self.terminal_program_error = None;
                self.record_completed_turn();
                self.notify_turn_end(crate::notify::TurnEnd::Completed, None);
                self.footer
                    .show_notice("tree turn completed — head moved to the new reply".to_string());
                self.finish_turn();
            }
            TreeTurnOutcome::Failed(error) => {
                self.terminal_program_status =
                    tui_terminal::terminal::state::ProgramStatusState::Error;
                self.terminal_program_error =
                    Some(error.lines().next().unwrap_or("Error").to_string());
                self.flush_stream_tail();
                self.turn_text.clear();
                self.turn_prompt.clear();
                self.pending_scroll.push(HistoryLine::new_role(
                    format!("✗ tree turn failed: {error}"),
                    Role::Error,
                ));
                self.notify_turn_end(crate::notify::TurnEnd::Failed, None);
                self.finish_turn();
            }
            TreeTurnOutcome::Cancelled => {
                self.terminal_program_status =
                    tui_terminal::terminal::state::ProgramStatusState::Idle;
                self.terminal_program_error = None;
                self.flush_stream_tail();
                self.turn_text.clear();
                self.turn_prompt.clear();
                self.pending_scroll.push(HistoryLine::new_role(
                    "■ tree turn cancelled".to_string(),
                    Role::Warning,
                ));
                self.notify_turn_end(crate::notify::TurnEnd::Interrupted, None);
                self.finish_turn();
            }
        }
    }
}
