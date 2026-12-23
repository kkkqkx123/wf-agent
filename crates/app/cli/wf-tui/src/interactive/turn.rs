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
            let profile_id = self.session_profile_id();
            let generation = self.session_generation();
            self.start_tree_turn(prompt, profile_id, generation);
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

    /// The thinking intent as a generation override, for persistence:
    /// unlike `session_generation` this stores the unclamped intent so a
    /// restored tab re-derives the effective level against whatever
    /// profile is current then. Absent keeps the profile default.
    pub(crate) fn session_generation_intent(
        &self,
    ) -> Option<wf_types::llm::generation::LlmGenerationParams> {
        self.thinking_override
            .map(wf_cli_shared::turn::generation_with_thinking)
    }

    /// The generation override the session settings carry on every turn:
    /// the effective thinking level merged over the profile generation
    /// by the gateway. Absent keeps the profile values untouched. The
    /// intent clamps to the effective profile at use so a switch never
    /// sends an unsupported level.
    pub(crate) fn session_generation(
        &self,
    ) -> Option<wf_types::llm::generation::LlmGenerationParams> {
        self.effective_thinking_level()
            .map(wf_cli_shared::turn::generation_with_thinking)
    }

    /// The profile record behind the current override, when the panel
    /// cache knows it. An explicit selection wins; otherwise the cached
    /// server default applies when known. Unknown means the caller must
    /// refuse local validation instead of guessing the canonical list.
    pub(crate) fn effective_profile(&self) -> Option<wf_types::llm::LlmProfile> {
        if let Some(id) = self.model_override.as_deref() {
            if let Some(found) = self
                .panel_profiles
                .iter()
                .find(|profile| profile.id == id)
                .cloned()
            {
                return Some(found);
            }
        }
        let default_id = self.panel_default_profile.as_deref()?;
        // An explicit but uncached selection is unknown, not default:
        // only fall back when nothing is selected.
        if self.model_override.is_some() {
            return None;
        }
        self.panel_profiles
            .iter()
            .find(|profile| profile.id == default_id)
            .cloned()
    }

    /// Effective thinking level: the intent clamped to the effective
    /// profile. `None` keeps the profile default.
    pub(crate) fn effective_thinking_level(
        &self,
    ) -> Option<wf_types::llm::generation::ThinkingLevel> {
        wf_cli_shared::turn::effective_thinking_level(
            self.thinking_override,
            self.effective_profile().as_ref(),
        )
    }

    /// Record one successful switch or restore marker into the
    /// in-memory log and the visible scrollback.
    pub(crate) fn record_switch(&mut self, detail: impl Into<String>) {
        self.switch_seq += 1;
        let line = format!("{} {}", self.switch_seq, detail.into());
        self.switch_log.push(line.clone());
        self.pending_scroll.push(HistoryLine::new_role(
            format!("switch: {line}"),
            Role::Muted,
        ));
    }

    /// Mirror the thinking override onto the footer status line.
    fn sync_footer_thinking(&mut self) {
        self.footer.state.thinking = self.thinking_override.map(|level| level.to_string());
    }

    /// Apply a profile picked in the model panel. The switch takes
    /// effect on the next turn: a running loop keeps the model frozen at
    /// its entry, queued prompts keep submit-time settings, and steering
    /// targets the running turn without switching. The thinking intent
    /// is preserved; only the effective level clamps with a note.
    pub(crate) fn apply_model_selection(&mut self, profile_id: String) {
        self.model_override = Some(profile_id.clone());
        self.footer.state.model = Some(profile_id.clone());
        let effective = self.effective_thinking_level();
        let mut clamp_note = String::new();
        if let (Some(want), Some(have)) = (self.thinking_override, effective) {
            if want != have {
                clamp_note =
                    format!("; thinking {want} unsupported by {profile_id}, effective {have}");
            }
        }
        self.sync_footer_thinking();
        let thinking = effective
            .map(|level| format!(" · thinking {level}"))
            .unwrap_or_default();
        self.record_switch(format!("model -> {profile_id}{thinking}{clamp_note}"));
        self.footer.show_notice(format!(
            "model: {profile_id}{thinking} · takes effect next turn{clamp_note}; queued prompts keep submit-time settings"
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
    /// `show` reports intent plus effective, `clear` drops the intent back
    /// to the profile level, and a level name sets the intent when the
    /// effective profile serves it. The intent survives model switches;
    /// the effective level clamps at use. Every successful change applies
    /// from the next turn; queued prompts keep submit-time settings. An
    /// unknown effective profile refuses instead of guessing support.
    pub(crate) fn apply_thinking_command(&mut self, argument: &str) {
        let profile = self.effective_profile();
        if profile.is_none() {
            // Unknown effective profile (empty cache or unknown default):
            // refuse instead of validating against a guessed list.
            let hint = if self.model_override.is_some() {
                "profile details unavailable; open the model panel first"
            } else {
                "default profile unknown; open the model panel first"
            };
            self.footer.show_notice(format!("thinking: {hint}"));
            return;
        }
        let supported = wf_cli_shared::turn::supported_thinking_levels(profile.as_ref());
        let supported_text = supported
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let profile_label = self
            .model_override
            .clone()
            .or_else(|| self.panel_default_profile.clone())
            .unwrap_or_else(|| "default profile".to_string());
        let effective = self.effective_thinking_level();
        let current = effective.or_else(|| {
            profile
                .as_ref()
                .and_then(wf_cli_shared::turn::profile_thinking_level)
        });
        match argument.trim().to_ascii_lowercase().as_str() {
            "" => match wf_cli_shared::turn::next_thinking_level(current, &supported) {
                Some(next) => {
                    self.thinking_override = Some(next);
                    self.sync_footer_thinking();
                    self.record_switch(format!("thinking -> {next}"));
                    self.footer.show_notice(format!(
                        "thinking: {next} · takes effect next turn; queued prompts keep submit-time settings"
                    ));
                }
                None => self
                    .footer
                    .show_notice("thinking: no level available for this profile"),
            },
            "show" => {
                let label = match (self.thinking_override, effective) {
                    (None, _) => "profile default".to_string(),
                    (Some(want), Some(have)) if want == have => want.to_string(),
                    (Some(want), Some(have)) => format!("{have} (want {want})"),
                    (Some(want), None) => want.to_string(),
                };
                self.footer.show_notice(format!(
                    "thinking: {label} · supported by {profile_label}: {supported_text}"
                ));
            }
            "clear" | "default" => {
                self.thinking_override = None;
                self.sync_footer_thinking();
                self.record_switch("thinking -> profile default".to_string());
                self.footer
                    .show_notice("thinking: profile default · takes effect next turn".to_string());
            }
            other => match wf_cli_shared::turn::parse_thinking_level_arg(other) {
                Some(level) if supported.contains(&level) => {
                    self.thinking_override = Some(level);
                    self.sync_footer_thinking();
                    self.record_switch(format!("thinking -> {level}"));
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
