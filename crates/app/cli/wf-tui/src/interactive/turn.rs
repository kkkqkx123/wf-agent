//! Turn lifecycle and streaming settlement for the interactive controller:
//! starting agent turns, pumping server events, and feeding the markdown
//! stream / pacer into the scrollback.

use wf_types::events::ExecutionStreamEvent;

use crate::transcript::{HistoryLine, Role};

use super::{InteractiveController, InteractiveEvent, NestedAgentLoopTarget};

/// Truncate a prompt into a short session title.
fn truncate_title(prompt: &str) -> String {
    truncate_title_for_title(prompt)
}

/// Truncate helper shared with the title request path so the LLM fallback
/// matches the plain truncation mode.
pub(crate) fn truncate_title_for_title(prompt: &str) -> String {
    let cleaned: String = prompt
        .lines()
        .next()
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        return String::new();
    }
    const LIMIT: usize = 40;
    if cleaned.chars().count() <= LIMIT {
        cleaned
    } else {
        let mut out: String = cleaned.chars().take(LIMIT.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

impl InteractiveController {
    /// Resolved auto title mode, defaulting to truncation.
    pub(crate) fn auto_title_mode() -> wf_cli_shared::app_config::AutoTitleMode {
        use wf_cli_shared::app_config::AutoTitleMode;
        let Some(path) = crate::app_config::config_file_path() else {
            return AutoTitleMode::Truncate;
        };
        match crate::app_config::ConfigManager::load(&path) {
            Ok(manager) => manager.config().terminal.auto_title_mode(),
            Err(_) => AutoTitleMode::Truncate,
        }
    }
}

/// Adapt server SSE frames into execution stream events, skipping the
/// stream metadata frame and unparsable frames.
pub(crate) fn cmd_stream_frames(
    stream: impl futures::Stream<Item = Result<wf_client::SseFrame, wf_client::ClientError>>
        + Send
        + 'static,
) -> impl futures::Stream<Item = Result<ExecutionStreamEvent, wf_client::ClientError>> + Unpin {
    use futures::StreamExt;
    Box::pin(stream)
        .filter_map(|item| async move {
            match item {
                Err(e) => Some(Err(e)),
                Ok(frame) => match wf_client::sse::decode_execution_frame(&frame) {
                    wf_client::sse::ExecutionFrame::Metadata(_) => None,
                    wf_client::sse::ExecutionFrame::Engine(base) => {
                        Some(Ok(ExecutionStreamEvent::Engine(base)))
                    }
                    wf_client::sse::ExecutionFrame::Event(event) => Some(Ok(event)),
                    wf_client::sse::ExecutionFrame::Raw(_) => None,
                },
            }
        })
        .boxed()
}

impl InteractiveController {
    /// Submit a prompt: start a turn, or append it to the running input
    /// surface while a turn is active. One turn runs at a time; queued
    /// prompts drain in order once the active turn reaches a terminal event.
    /// While a nested workflow execution is attached, submits address the
    /// selected nested target by execution id plus node id and never fall
    /// back to a bare loop id.
    pub(crate) fn submit_prompt(&mut self, prompt: String) {
        if self.turn_task.is_some() {
            if self.nested_append_enabled() {
                let mode = Some(self.append_mode.clone());
                self.submit_nested_text(None, prompt, mode);
                return;
            }
            if let Some(loop_id) = self.active_agent_loop_id.clone() {
                let client = self.client.clone();
                let tx = self.tx.clone();
                let mode = self.append_mode.clone();
                let text = prompt.clone();
                let fallback = prompt.clone();
                tokio::spawn(async move {
                    let result = client
                        .append_agent_loop(&loop_id, text, Some(mode), None)
                        .await;
                    let notice = match result {
                        Ok(_) => "input appended to the running agent".to_string(),
                        Err(e) => {
                            let _ = tx.send(InteractiveEvent::QueuePrompt(fallback));
                            format!("append failed: {e}; kept in local queue (not server buffered), retry from /queued")
                        }
                    };
                    let _ = tx.send(InteractiveEvent::Notice(notice));
                });
                self.footer.show_notice("appending to the running agent...");
                return;
            }
            // No loop id is ready yet: stage the input in the local queue
            // without disguising it as server buffered.
            self.enqueue_prompt(prompt);
            self.footer
                .show_notice("loop not ready, staged locally (not server buffered)");
            return;
        }
        if self.tree_mode {
            self.start_tree_turn(prompt);
            return;
        }
        let profile_id = self.session_profile_id();
        let generation = self.session_generation();
        self.start_turn(prompt, None, profile_id, generation);
    }

    /// Queue a prompt with the session settings snapshot taken now, so a
    /// later model or thinking switch cannot retarget it at drain time.
    pub(crate) fn enqueue_prompt(&mut self, text: String) {
        let profile_id = self.session_profile_id();
        let generation = self.session_generation();
        self.prompt_queue
            .push_with_settings(text, profile_id, generation);
    }

    /// The profile id the session override selects, when set. The panel
    /// stores the profile id and every turn path (agent, tree, recap,
    /// title) sends that same id; there is no id-to-model-name mapping.
    pub(crate) fn session_profile_id(&self) -> Option<String> {
        self.model_override.clone()
    }

    /// The generation override the session settings carry on every turn:
    /// the thinking level override merged over the profile generation by
    /// the gateway. Absent keeps the profile values untouched.
    pub(crate) fn session_generation(
        &self,
    ) -> Option<wf_types::llm::generation::LlmGenerationParams> {
        self.thinking_override
            .map(wf_cli_shared::turn::generation_with_thinking)
    }

    /// The profile record behind the current override, when the panel
    /// cache knows it. Capability derivation reads it; absence means the
    /// server default profile applies and derivation falls back to the
    /// full canonical level list.
    pub(crate) fn effective_profile(&self) -> Option<wf_types::llm::LlmProfile> {
        let id = self.model_override.as_deref()?;
        self.panel_profiles
            .iter()
            .find(|profile| profile.id == id)
            .cloned()
    }

    /// Mirror the thinking override onto the footer status line.
    fn sync_footer_thinking(&mut self) {
        self.footer.state.thinking = self.thinking_override.map(|level| level.to_string());
    }

    /// Apply a profile picked in the model panel. The switch takes
    /// effect on the next turn: a running loop keeps the model frozen at
    /// its entry. A thinking override the new profile cannot serve is
    /// clamped to the nearest supported level with an explicit note.
    pub(crate) fn apply_model_selection(&mut self, profile_id: String) {
        self.model_override = Some(profile_id.clone());
        self.footer.state.model = Some(profile_id.clone());
        let profile = self.effective_profile();
        let mut clamp_note = String::new();
        if let Some(level) = self.thinking_override {
            let supported = wf_cli_shared::turn::supported_thinking_levels(profile.as_ref());
            if !supported.contains(&level) {
                let clamped = wf_cli_shared::turn::clamp_thinking_level(level, &supported);
                self.thinking_override = Some(clamped);
                clamp_note =
                    format!("; thinking {level} unsupported by {profile_id}, clamped to {clamped}");
            }
        }
        self.sync_footer_thinking();
        let thinking = self
            .thinking_override
            .map(|level| format!(" · thinking {level}"))
            .unwrap_or_default();
        self.footer.show_notice(format!(
            "model: {profile_id}{thinking} · takes effect next turn{clamp_note}"
        ));
    }

    /// Restore persisted session settings (tab snapshot) without a notice.
    pub(crate) fn apply_restored_settings(
        &mut self,
        profile_id: Option<String>,
        generation: Option<wf_types::llm::generation::LlmGenerationParams>,
    ) {
        self.model_override = profile_id.clone();
        self.footer.state.model = profile_id;
        self.thinking_override = wf_cli_shared::turn::thinking_level_of(generation.as_ref());
        self.sync_footer_thinking();
    }

    /// Run the thinking command: bare cycles to the next supported level,
    /// `show` lists support, `clear` drops the override back to the
    /// profile level, and a level name sets it (rejected when the
    /// effective profile cannot serve it). Every successful change
    /// applies from the next turn.
    pub(crate) fn apply_thinking_command(&mut self, argument: &str) {
        let profile = self.effective_profile();
        let supported = wf_cli_shared::turn::supported_thinking_levels(profile.as_ref());
        let supported_text = supported
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let profile_label = self
            .model_override
            .clone()
            .unwrap_or_else(|| "default profile".to_string());
        let current = self.thinking_override.or_else(|| {
            profile
                .as_ref()
                .and_then(wf_cli_shared::turn::profile_thinking_level)
        });
        match argument.trim().to_ascii_lowercase().as_str() {
            "" => match wf_cli_shared::turn::next_thinking_level(current, &supported) {
                Some(next) => {
                    self.thinking_override = Some(next);
                    self.sync_footer_thinking();
                    self.footer
                        .show_notice(format!("thinking: {next} · takes effect next turn"));
                }
                None => self
                    .footer
                    .show_notice("thinking: no level available for this profile"),
            },
            "show" => {
                let label = current
                    .map(|level| level.to_string())
                    .unwrap_or_else(|| "profile default".to_string());
                self.footer.show_notice(format!(
                    "thinking: {label} · supported by {profile_label}: {supported_text}"
                ));
            }
            "clear" | "default" => {
                self.thinking_override = None;
                self.sync_footer_thinking();
                self.footer
                    .show_notice("thinking: profile default · takes effect next turn".to_string());
            }
            other => match wf_cli_shared::turn::parse_thinking_level_arg(other) {
                Some(level) if supported.contains(&level) => {
                    self.thinking_override = Some(level);
                    self.sync_footer_thinking();
                    self.footer.show_notice(format!(
                        "thinking: {level} · takes effect next turn"
                    ));
                }
                Some(level) => self.footer.show_notice(format!(
                    "thinking level {level} not supported by {profile_label}; supported: {supported_text}"
                )),
                None => self.footer.show_notice(format!(
                    "unknown thinking level '{other}'; expected one of: {supported_text} (or clear)"
                )),
            },
        }
    }
}

/// List nested targets in the background. Loud listings report rows via
/// the loaded event; silent recalibrations only update state. Loud
/// failures surface as a failed event; silent ones are ignored.
fn spawn_nested_list(
    client: wf_client::WfClient,
    tx: tokio::sync::mpsc::UnboundedSender<InteractiveEvent>,
    execution: String,
    silent: bool,
) {
    tokio::spawn(async move {
        match client.list_workflow_agent_loops(&execution).await {
            Ok(loops) => {
                let targets = loops
                    .into_iter()
                    .map(|entry| {
                        let mut target = NestedAgentLoopTarget::from(entry);
                        target.execution_id = execution.clone();
                        target
                    })
                    .collect();
                let _ = tx.send(InteractiveEvent::NestedTargetsLoaded {
                    execution_id: execution,
                    targets,
                    silent,
                });
            }
            Err(e) => {
                if !silent {
                    let _ = tx.send(InteractiveEvent::NestedTargetsFailed {
                        execution_id: execution,
                        error: e.to_string(),
                    });
                }
            }
        }
    });
}

/// Re-list nested targets after a successful nested command so the pending
/// counts stay calibrated. Best-effort: list failures stay silent here.
pub(crate) fn recalibrate_nested_targets(
    client: &wf_client::WfClient,
    tx: &tokio::sync::mpsc::UnboundedSender<InteractiveEvent>,
    execution: &str,
) {
    spawn_nested_list(client.clone(), tx.clone(), execution.to_string(), true);
}

/// One session-memory message carrying plain text in the given role.
fn session_message(role: wf_types::message::MessageRole, text: &str) -> wf_types::message::Message {
    wf_types::message::Message {
        id: wf_common::generate_id(),
        role,
        content: wf_types::message::MessageContentValue::Text(text.to_string()),
        timestamp: wf_common::now(),
        tool_call_id: None,
        tool_name: None,
        tool_calls: None,
        thinking: None,
        thinking_signature: None,
        metadata: None,
    }
}

/// User prompts carried by replay lines, oldest first: accent-role rows
/// starting with the live (`❯ `) or replay (`> `) prompt mark. Used to seed
/// the composer's input history so resumed sessions recall earlier prompts.
fn user_prompts_from_lines(lines: &[HistoryLine]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| line.role == Role::Accent)
        .filter_map(|line| {
            let text = line.raw_lines(1000).join(" ");
            let stripped = text
                .strip_prefix("> ")
                .or_else(|| text.strip_prefix(">"))
                .or_else(|| text.strip_prefix("❯ "))
                .or_else(|| text.strip_prefix("❯"))?;
            let trimmed = stripped.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .collect()
}

mod nested;
mod queue;
mod stream;
mod tree;
