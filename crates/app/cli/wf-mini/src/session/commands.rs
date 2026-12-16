//! Mini session slash command dispatch.

use super::*;
use crate::input::SlashCommand;
use crate::output::{self};
use wf_cli_shared::display::MarkdownMode;

impl NativeSession {
    /// Returns what the loop should do next.
    pub(crate) async fn handle_command(&mut self, command: SlashCommand) -> CommandAction {
        match command {
            SlashCommand::Quit => CommandAction::Exit,
            SlashCommand::Help => {
                output::diag_line("commands: /help show this help, /clear print a separator, /new start a fresh conversation, /checkpoints list checkpoints, /recap show a one-line recap of the turn, /compact [reason] compact the current loop, /quit exit (Ctrl-D also exits)");
                output::diag_line("sessions: /sessions [--named] [filter] list recent server sessions newest-first as [n] id · title · status · age (quoted \"phrase\" matches exactly, --named hides untitled), /resume [n|id-or-filter] continue a session (bare resumes latest, number reuses the last listing), /rename <title> rename current session, /delete [n|id-or-filter] delete a session in two steps (repeat the same command to confirm, bare deletes current), /servers list known backends with reachability (read-only)");
                output::diag_line("history: /history [prefix] list recent prompts (optional prefix filter), /rerun [n] re-ask prompt n (default: last), /history rm <n> forget entry n, /history clear forget all");
                output::diag_line("model & thinking: /model [profile_id] list or switch the LLM profile for the next turn, /thinking [level|show|clear] cycle, show or set the thinking level (bare cycles; /reasoning is display visibility only); queued prompts keep submit-time settings, steering targets the running turn without switching");
                output::diag_line("display: /markdown [raw|plain|styled] set or show stdout rendering, /reasoning [on|off], /usage [on|off], /tools [on|off], /tooldetail [low|medium|high], /display show all");
                output::diag_line("full output: inline tool previews are capped excerpts; expand in the full TUI viewer or query execution detail/audit for the retained prefix (headless `wf run` keeps lifecycle lines only)");
                output::diag_line("nested loops: /loops [execution] list workflow nested targets, /steer [--node <id>] <text> steering input, /followup [--node <id>] <text> follow-up input, /append-mode [--node <id>] steering|followup, /convert-pending [--node <id>]");
                output::diag_line("context: /context show keys, /context clear, /context {json} replace, /context set KEY VALUE, /context remove KEY, /context-file <path> load");
                output::diag_line("keys: Tab or Right-arrow (at line end) accept the suggestion, Ctrl-Right or Alt-f accept one word, Up/Down browse history by prefix, Alt-b/Alt-f word motion, Alt-d/Alt-Backspace kill word, Alt-. insert history tail word, Ctrl-C cancels the running turn, Ctrl-C twice at the prompt quits, Ctrl-D quits");
                output::diag_line(
                    "notes: the full history stays in memory; prompt history is plain text on disk (see --history-file/--no-history); workflows run via `wf run --workflow` and the management subcommands",
                );
                output::diag_line(
                    "images: /image <path-or-url>... stage images for the next turn, /image lists staged, /image rm <n> removes one, /image clear drops them; /attach <path>... stage text files, /attach lists staged, /attach rm <n> removes one, /attach clear drops them; /image-detail [auto|low|high|original|clear] sets detail for newly staged images; `@file:<path>` mentions resolve images server-side",
                );
                if !self.plugin_slash.is_empty() {
                    let mut local: Vec<String> = Vec::new();
                    let mut remote: Vec<String> = Vec::new();
                    for plugin in &self.plugin_slash {
                        let target = if plugin.origin == wf_types::cli::CliCommandOrigin::Local {
                            &mut local
                        } else {
                            &mut remote
                        };
                        target.push(format!("/{}", plugin.name));
                    }
                    local.sort();
                    local.dedup();
                    remote.sort();
                    remote.dedup();
                    if !local.is_empty() {
                        output::diag_line(&format!("plugins (local): {}", local.join(" ")));
                    }
                    if !remote.is_empty() {
                        output::diag_line(&format!("plugins (server): {}", remote.join(" ")));
                    }
                }
                CommandAction::Continue
            }
            SlashCommand::Clear => {
                output::diag_line("---");
                CommandAction::Continue
            }
            SlashCommand::Checkpoints => {
                let client = self.client.clone();
                match client
                    .get_json::<serde_json::Value>("/api/v1/checkpoints")
                    .await
                {
                    Ok(data) => {
                        let items = data
                            .get("data")
                            .and_then(|v| v.as_array())
                            .cloned()
                            .unwrap_or_default();
                        if items.is_empty() {
                            output::diag_line("no checkpoints");
                        } else {
                            for c in items {
                                let id = c.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                                let entity =
                                    c.get("entity_id").and_then(|v| v.as_str()).unwrap_or("?");
                                let status =
                                    c.get("status").and_then(|v| v.as_str()).unwrap_or("?");
                                output::diag_line(&format!("{id}  {entity}  {status}"));
                            }
                        }
                    }
                    Err(err) => output::diag_line(&format!("checkpoint list failed: {err}")),
                }
                CommandAction::Continue
            }
            SlashCommand::New => {
                self.transcript.clear();
                self.anchor = format!("mini-{}", wf_common::generate_id());
                self.pending_delete = None;
                self.nested_execution_id = None;
                self.nested_selected_node = None;
                self.nested_loops = Vec::new();
                self.staged_images.clear();
                self.staged_attachments.clear();
                self.switch_log.clear();
                self.switch_seq = 0;
                self.note_turn_started();
                self.set_terminal_title();
                output::diag_line(&format!(
                    "started a new conversation (session {})",
                    self.anchor
                ));
                output::diag_line(&format!("kept {}", self.settings_line()));
                CommandAction::Continue
            }
            SlashCommand::History(prefix) => {
                if !self.switch_log.is_empty()
                    && prefix.as_deref().is_none_or(|p| p.trim().is_empty())
                {
                    for entry in &self.switch_log {
                        output::diag_line(&format!("switch: {entry}"));
                    }
                }
                if self.history.is_empty() {
                    if self.switch_log.is_empty() {
                        output::diag_line("no history yet");
                    }
                    return CommandAction::Continue;
                }
                match prefix.as_deref() {
                    None => {
                        for (number, entry) in self.history.recent(20) {
                            output::diag_line(&format!("{number}: {entry}"));
                        }
                    }
                    Some(prefix) => {
                        let shown = self.history.filter_prefix(prefix);
                        if shown.is_empty() {
                            output::diag_line(&format!("no match for prefix '{prefix}'"));
                        } else {
                            for (number, entry) in shown {
                                output::diag_line(&format!("{number}: {entry}"));
                            }
                            // Cooked mode cannot draw the ghost dim after the
                            // cursor; print what the raw-mode prediction would
                            // complete to (same newest-match function).
                            if let Some(suffix) = self.history.suggest(prefix) {
                                output::diag_line(&format!("suggestion: {prefix}{suffix}"));
                            }
                        }
                    }
                }
                CommandAction::Continue
            }
            SlashCommand::HistoryRemove(number) => {
                match self.history.remove(number) {
                    Some(entry) => {
                        output::diag_line(&format!("forgot history entry {number}: {entry}"))
                    }
                    None => output::diag_line(&format!(
                        "no history entry {number} (history holds {} entries)",
                        self.history.len()
                    )),
                }
                CommandAction::Continue
            }
            SlashCommand::HistoryClear => {
                let count = self.history.len();
                self.history.clear_all();
                output::diag_line(&format!(
                    "cleared {count} history {}",
                    if count == 1 { "entry" } else { "entries" }
                ));
                CommandAction::Continue
            }
            SlashCommand::Rerun(number) => {
                let resolved = number.unwrap_or_else(|| self.history.len());
                match self.history.get(resolved) {
                    Some(entry) => {
                        let question = entry.to_string();
                        output::diag_line(&format!("rerun {resolved}: {question}"));
                        CommandAction::Ask(question)
                    }
                    None => {
                        output::diag_line(&format!(
                            "no history entry {resolved} (history holds {} entries)",
                            self.history.len()
                        ));
                        CommandAction::Continue
                    }
                }
            }
            SlashCommand::Markdown(mode) => {
                match mode {
                    None => output::diag_line(&format!(
                        "markdown: {} (raw|plain|styled)",
                        self.display.markdown.as_str()
                    )),
                    Some(raw) => match MarkdownMode::parse_opt(&raw) {
                        Some(parsed) => {
                            self.display.markdown = parsed;
                            output::diag_line(&format!(
                                "markdown: {}",
                                self.display.markdown.as_str()
                            ));
                        }
                        None => output::diag_line(&format!(
                            "unknown markdown mode '{raw}' (raw|plain|styled)"
                        )),
                    },
                }
                CommandAction::Continue
            }
            SlashCommand::Model(target) => {
                match self.ensure_profiles().await {
                    Ok(()) => {}
                    Err(error) => {
                        output::diag_line(&format!("model: {error}"));
                        return CommandAction::Continue;
                    }
                }
                match target {
                    None => {
                        if self.profiles.is_empty() {
                            output::diag_line("model: no profiles configured on the server");
                        } else {
                            for profile in &self.profiles {
                                let marker = if self.model.as_deref() == Some(profile.id.as_str()) {
                                    "* "
                                } else if self.model.is_none()
                                    && self.default_profile.as_deref() == Some(profile.id.as_str())
                                {
                                    "* "
                                } else {
                                    "  "
                                };
                                let thinking = wf_cli_shared::turn::profile_thinking_level(profile)
                                    .map(|level| format!(" · thinking {level}"))
                                    .unwrap_or_default();
                                output::diag_line(&format!(
                                    "{marker}{} · {}{thinking}",
                                    profile.id, profile.model
                                ));
                            }
                        }
                        output::diag_line(&format!(
                            "{} · usage: /model <profile_id> (takes effect next turn; queued prompts keep submit-time settings)",
                            self.settings_line()
                        ));
                    }
                    Some(id) => {
                        let known = self
                            .profiles
                            .iter()
                            .find(|profile| profile.id == id)
                            .cloned();
                        match known {
                            None => {
                                let available = self
                                    .profiles
                                    .iter()
                                    .map(|profile| profile.id.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                output::diag_line(&format!(
                                    "model: unknown profile '{id}' (available: {available})"
                                ));
                            }
                            Some(profile) => {
                                self.model = Some(id.clone());
                                let effective = self.effective_thinking_level();
                                let mut note = String::new();
                                if let (Some(want), Some(have)) = (self.thinking_level, effective) {
                                    if want != have {
                                        note = format!(
                                            "; thinking {want} unsupported by {id}, effective {have}"
                                        );
                                    }
                                }
                                self.record_switch(format!(
                                    "model -> {id} ({}){note}",
                                    profile.model
                                ));
                                output::diag_line(&format!(
                                    "model: {id} ({}) · takes effect next turn{note}; queued prompts keep submit-time settings",
                                    profile.model
                                ));
                            }
                        }
                    }
                }
                CommandAction::Continue
            }
            SlashCommand::Thinking(argument) => {
                match self.ensure_profiles().await {
                    Ok(()) => {}
                    Err(error) => {
                        output::diag_line(&format!("thinking: {error}"));
                        return CommandAction::Continue;
                    }
                }
                // An unselected model with an unknown default cannot be
                // validated locally; refuse instead of guessing the full
                // canonical list.
                if self.model.is_none() && self.effective_profile().is_none() {
                    output::diag_line(
                        "thinking: default profile unknown; run /model first to load profiles",
                    );
                    return CommandAction::Continue;
                }
                self.apply_thinking_command(argument.as_deref());
                CommandAction::Continue
            }
            SlashCommand::Reasoning(toggle) => {
                self.apply_toggle("reasoning", toggle, |config, show| {
                    config.show_reasoning = show;
                });
                CommandAction::Continue
            }
            SlashCommand::Usage(toggle) => {
                self.apply_toggle("usage", toggle, |config, show| {
                    config.show_usage = show;
                });
                CommandAction::Continue
            }
            SlashCommand::Tools(toggle) => {
                self.apply_toggle("tools", toggle, |config, show| {
                    config.show_tools = show;
                });
                CommandAction::Continue
            }
            SlashCommand::ToolDetail(level) => {
                match level.as_deref() {
                    None => {
                        output::diag_line(&format!(
                            "tooldetail: {}",
                            self.display.tool_output.level.label()
                        ));
                    }
                    Some(raw) => match crate::display::parse_tool_detail(raw) {
                        Some(parsed) => {
                            self.display.tool_output.level = parsed;
                            output::diag_line(&format!(
                                "tooldetail: {}",
                                self.display.tool_output.level.label()
                            ));
                        }
                        None => output::diag_line(&format!(
                            "unknown tool detail '{raw}' (low|medium|high)"
                        )),
                    },
                }
                CommandAction::Continue
            }
            SlashCommand::Display => {
                output::diag_line(&format!("display: {}", self.display.describe()));
                output::diag_line(&self.plugin_settings_text());
                CommandAction::Continue
            }
            SlashCommand::Context(arg) => {
                match arg.as_deref().map(str::trim) {
                    None | Some("") => {
                        if self.session_context.is_empty() {
                            output::diag_line("context: (empty)");
                        } else {
                            let keys: Vec<&String> = self.session_context.keys().collect();
                            output::diag_line(&format!(
                                "context: {} key(s): {}",
                                keys.len(),
                                keys.iter()
                                    .map(|k| k.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ));
                        }
                    }
                    Some("clear") => {
                        self.session_context.clear();
                        output::diag_line("context cleared");
                    }
                    // Well-formed subcommands parse into typed variants;
                    // reaching here means wrong arity, so report usage.
                    Some(text) if text.split_whitespace().next() == Some("set") => {
                        output::diag_line("usage: /context set KEY VALUE");
                    }
                    Some(text)
                        if matches!(
                            text.split_whitespace().next(),
                            Some("remove") | Some("unset")
                        ) =>
                    {
                        output::diag_line("usage: /context remove KEY");
                    }
                    Some(json) => {
                        match wf_cli_shared::turn::parse_agent_context(Some(json), None) {
                            Ok(map) => {
                                self.session_context = map;
                                output::diag_line(&format!(
                                    "context set: {} key(s)",
                                    self.session_context.len()
                                ));
                            }
                            Err(err) => output::diag_line(&format!("invalid context: {err}")),
                        }
                    }
                }
                CommandAction::Continue
            }
            SlashCommand::ContextSet { key, value } => {
                match wf_cli_shared::turn::parse_context_key_value(key.as_str(), value.as_str()) {
                    Ok((name, parsed)) => {
                        self.session_context.insert(name.clone(), parsed);
                        output::diag_line(&format!(
                            "context set: key='{name}' ({} key(s))",
                            self.session_context.len()
                        ));
                    }
                    Err(err) => output::diag_line(&format!("invalid context set: {err}")),
                }
                CommandAction::Continue
            }
            SlashCommand::ContextRemove { key } => {
                let name = key.trim();
                if self.session_context.remove(name).is_some() {
                    output::diag_line(&format!(
                        "context removed: key='{name}' ({} key(s))",
                        self.session_context.len()
                    ));
                } else {
                    output::diag_line(&format!("context has no key '{name}'"));
                }
                CommandAction::Continue
            }
            SlashCommand::ContextFile(path) => {
                let path = std::path::PathBuf::from(&path);
                match wf_cli_shared::turn::parse_agent_context(None, Some(&path)) {
                    Ok(map) => {
                        self.session_context = map;
                        output::diag_line(&format!(
                            "context loaded: {} key(s)",
                            self.session_context.len()
                        ));
                    }
                    Err(err) => output::diag_line(&format!("invalid context file: {err}")),
                }
                CommandAction::Continue
            }
            SlashCommand::Image(args) => {
                self.stage_images(args);
                CommandAction::Continue
            }
            SlashCommand::ImageDetail(raw) => {
                self.set_image_detail(raw);
                CommandAction::Continue
            }
            SlashCommand::Attach(args) => {
                self.stage_attachments(args);
                CommandAction::Continue
            }
            SlashCommand::Recap => {
                self.request_recap_now().await;
                CommandAction::Continue
            }
            SlashCommand::Compact(reason) => {
                self.request_compact_now(reason).await;
                CommandAction::Continue
            }
            SlashCommand::Steer { node, text } => {
                self.submit_loop_text(node, text, "steering").await;
                CommandAction::Continue
            }
            SlashCommand::Followup { node, text } => {
                self.submit_loop_text(node, text, "followup").await;
                CommandAction::Continue
            }
            SlashCommand::AppendMode { node, mode } => {
                let mode_str = mode.unwrap_or_else(|| "followup".to_string());
                if mode_str != "steering" && mode_str != "followup" {
                    output::diag_line("usage: /append-mode [--node <id>] steering|followup");
                    return CommandAction::Continue;
                }
                self.set_loop_append_mode(node, mode_str).await;
                CommandAction::Continue
            }
            SlashCommand::ConvertPending { node } => {
                self.convert_loop_pending(node).await;
                CommandAction::Continue
            }
            SlashCommand::Loops(execution) => {
                self.list_nested_loops(execution).await;
                CommandAction::Continue
            }
            SlashCommand::Sessions(filter) => {
                self.list_sessions(filter).await;
                CommandAction::Continue
            }
            SlashCommand::Servers => {
                self.list_servers().await;
                CommandAction::Continue
            }
            SlashCommand::Resume(target) => {
                self.resume_to(target).await;
                CommandAction::Continue
            }
            SlashCommand::Rename(title) => {
                self.rename_current(title).await;
                CommandAction::Continue
            }
            SlashCommand::Delete(target) => {
                self.delete_session(target).await;
                CommandAction::Continue
            }
            SlashCommand::Plugin { name, .. } => {
                if let Some(entry) = self.plugin_entry_matches(&name) {
                    if !entry.matches_connection_overlay(true, false) {
                        output::diag_line(&format!(
                            "plugin command '/{name}' is not available here"
                        ));
                        return CommandAction::Continue;
                    }
                }
                output::diag_line(&format!(
                    "plugin command '/{name}' is registered but not executable in this shell"
                ));
                CommandAction::Continue
            }
        }
    }

    /// Resolve the nested submit target: an explicit `--node` wins, then
    /// the sticky selection, then the single entry of the last `/loops`
    /// snapshot. `Err` carries the user-facing reason for the diag line.
    pub(crate) fn resolve_nested_node(&self, explicit: Option<String>) -> Result<String, String> {
        if let Some(node) = explicit {
            return Ok(node);
        }
        if let Some(selected) = self.nested_selected_node.clone() {
            return Ok(selected);
        }
        if self.nested_loops.len() == 1 {
            return Ok(self.nested_loops[0].node_id.clone());
        }
        if self.nested_loops.is_empty() {
            return Err("no nested target selected; run /loops <execution> first".to_string());
        }
        Err("multiple nested targets; pass --node <id> (see /loops)".to_string())
    }

    /// Keep a failed submit text in prompt history so it can be retried
    /// via history recall instead of being silently dropped.
    pub(crate) fn keep_failed_input(&mut self, text: &str) {
        self.history.push(text);
    }

    /// List known backends with live reachability, read-only. Prefers
    /// the server list with live status; falls back to local direct
    /// probing when the management service is unreachable or disabled.
    /// Names come from the registry; the current row marks this session's
    /// connection, which never changes here.
    pub(crate) async fn list_servers(&self) {
        if let Ok(Some(snapshot)) =
            wf_cli_shared::backends::fetch_server_backends(&self.client).await
        {
            let rows = snapshot.backends;
            if let Some(error) = snapshot.backup_round_error {
                output::diag_line(&format!("backup round error: {error}"));
            }
            if rows.is_empty() {
                output::diag_line("no known backends");
                return;
            }
            let current = self.client.base_url().to_string();
            for row in &rows {
                let url = row.url.clone().unwrap_or_default();
                let reachable = row
                    .status
                    .as_ref()
                    .map(|status| status.reachable)
                    .unwrap_or(false);
                let state = if reachable {
                    "reachable"
                } else {
                    "unreachable"
                };
                let version = row
                    .status
                    .as_ref()
                    .and_then(|status| status.version.clone())
                    .unwrap_or_else(|| "-".to_string());
                let mark = if url == current { " (current)" } else { "" };
                let tunnel = match row.tunnel.as_ref() {
                    Some(tunnel) if tunnel.running => " · tunnel=up",
                    Some(tunnel) if tunnel.interrupted_reason.is_some() => " · tunnel=interrupted",
                    _ => "",
                };
                output::diag_line(&format!(
                    "{} · {url}{mark} · {state} · v{version}{tunnel}",
                    row.name
                ));
            }
            return;
        }
        let current = self.client.base_url().to_string();
        let statuses =
            wf_cli_shared::probe_backends(wf_cli_shared::collect_backend_candidates(&current))
                .await;
        if statuses.is_empty() {
            output::diag_line("no known backends");
            return;
        }
        for status in &statuses {
            let name = status.name.as_deref().unwrap_or("-");
            let state = if status.reachable {
                "reachable"
            } else {
                "unreachable"
            };
            let version = status.version.as_deref().unwrap_or("-");
            let mark = if status.current { " (current)" } else { "" };
            output::diag_line(&format!(
                "{name} · {}{mark} · {state} · v{version}",
                status.url
            ));
        }
    }

    /// Manual `/compact`: drive the current loop's bound engine through the
    /// shared compact face and print a one-line result. A missing loop or a
    /// failed request is reported as a diagnostic; the prompt keeps running.
    pub(crate) async fn request_compact_now(&self, reason: Option<String>) {
        let Some(loop_id) = self.current_loop_id.clone() else {
            output::diag_line("※ compact: no active agent loop");
            return;
        };
        let body = serde_json::json!({ "reason": reason.unwrap_or_default() });
        let path = format!("/api/v1/agent-loops/{}/compact", urlencode(&loop_id));
        let response: Result<serde_json::Value, _> = self.client.post_json(&path, &body).await;
        match response {
            Ok(value) => {
                let data = value.get("data");
                let kind = data
                    .and_then(|d| d.get("kind"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                let engine = data
                    .and_then(|d| d.get("engine"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("-");
                let detail = data
                    .and_then(|d| d.get("detail"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                output::diag_line(&format!(
                    "※ compact [{engine}]: {kind}{}",
                    if detail.is_empty() {
                        String::new()
                    } else {
                        format!(" · {detail}")
                    }
                ));
            }
            Err(e) => output::diag_line(&format!("※ compact failed: {e}")),
        }
    }

    /// Load the server profile list into the cache. The response may be a
    /// bare array or an envelope wrapping one under `data`/`items`.
    /// An empty list is valid (server has no profiles); fetch failures
    /// are the only hard error so listing can report emptiness itself.
    pub(crate) async fn fetch_profiles(&mut self) -> Result<(), String> {
        let value: serde_json::Value = self
            .client
            .get_json("/api/v1/llm/profiles")
            .await
            .map_err(|error| error.to_string())?;
        self.profiles = Self::parse_profiles_value(&value);
        Ok(())
    }

    /// Load the server default profile id. Accepts both the envelope and
    /// bare shapes; failures are best-effort so listing still works when
    /// only the default lookup is down.
    pub(crate) async fn fetch_default_profile(&mut self) {
        let value: Result<serde_json::Value, _> =
            self.client.get_json("/api/v1/llm/profiles/default").await;
        let id = value.ok().and_then(|v| {
            v.get("data")
                .and_then(|d| d.get("id"))
                .or_else(|| v.get("id"))
                .and_then(|id| id.as_str())
                .map(str::to_string)
        });
        if let Some(id) = id.filter(|id| !id.trim().is_empty()) {
            self.default_profile = Some(id);
        }
    }

    /// Ensure the profile cache is ready for a model or thinking command:
    /// fetch the list when empty and refresh the default id best-effort.
    /// An empty cache after fetching is a hard error so callers never
    /// validate against a guessed canonical list.
    pub(crate) async fn ensure_profiles(&mut self) -> Result<(), String> {
        if self.profiles.is_empty() {
            self.fetch_profiles().await?;
        }
        if self.default_profile.is_none() {
            self.fetch_default_profile().await;
        }
        Ok(())
    }

    /// Fetch the persisted settings of one execution
    /// (`GET /agent-executions/{id}`): the frozen `loop_config` model
    /// plus thinking level. Unknown shapes yield `(None, None)`.
    pub(crate) async fn fetch_execution_settings(
        &self,
        id: &str,
    ) -> (
        Option<String>,
        Option<wf_types::llm::generation::ThinkingLevel>,
    ) {
        let value: Result<serde_json::Value, _> = self
            .client
            .get_json(&format!("/api/v1/agent-executions/{}", urlencode(id)))
            .await;
        match value {
            Ok(v) => wf_cli_shared::turn::parse_execution_settings(&v),
            Err(_) => (None, None),
        }
    }

    /// Parse profile records out of a profiles response value.
    pub(crate) fn parse_profiles_value(
        value: &serde_json::Value,
    ) -> Vec<wf_types::llm::LlmProfile> {
        let inner = value.get("data").unwrap_or(value);
        let items = inner
            .get("items")
            .and_then(|items| items.as_array())
            .or_else(|| inner.as_array())
            .cloned()
            .unwrap_or_default();
        items
            .iter()
            .filter_map(|item| {
                serde_json::from_value::<wf_types::llm::LlmProfile>(item.clone()).ok()
            })
            .collect()
    }

    /// The cached profile record for the current selection, when known.
    pub(crate) fn current_profile(&self) -> Option<wf_types::llm::LlmProfile> {
        let id = self.model.as_deref()?;
        self.profiles
            .iter()
            .find(|profile| profile.id == id)
            .cloned()
    }

    /// Profile used for capability checks: the explicit selection, else
    /// the server default when its id is known and cached.
    pub(crate) fn effective_profile(&self) -> Option<wf_types::llm::LlmProfile> {
        if let Some(explicit) = self.current_profile() {
            return Some(explicit);
        }
        let default_id = self.default_profile.as_deref()?;
        self.profiles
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
            self.thinking_level,
            self.effective_profile().as_ref(),
        )
    }

    /// One-line settings echo for resume and new-session notices.
    pub(crate) fn settings_line(&self) -> String {
        wf_cli_shared::turn::settings_summary_line(
            self.model.as_deref(),
            self.thinking_level,
            self.effective_thinking_level(),
        )
    }

    /// Record one successful switch or restore marker in memory.
    pub(crate) fn record_switch(&mut self, detail: impl Into<String>) {
        self.switch_seq += 1;
        self.switch_log
            .push(format!("{} {}", self.switch_seq, detail.into()));
    }

    /// Apply the thinking command: bare cycles to the next supported
    /// level, `show` reports intent plus effective, `clear` drops the
    /// intent back to the profile default, and a level name sets the
    /// intent when the effective profile serves it. The intent is
    /// preserved across model switches; the effective level clamps at
    /// use. Changes apply from the next turn; queued prompts keep
    /// submit-time settings.
    pub(crate) fn apply_thinking_command(&mut self, argument: Option<&str>) {
        let profile = self.effective_profile();
        let supported = wf_cli_shared::turn::supported_thinking_levels(profile.as_ref());
        let supported_text = supported
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        let profile_label = self
            .model
            .clone()
            .or_else(|| self.default_profile.clone())
            .unwrap_or_else(|| "default profile".to_string());
        let effective = self.effective_thinking_level();
        let current = effective.or_else(|| {
            profile
                .as_ref()
                .and_then(wf_cli_shared::turn::profile_thinking_level)
        });
        match argument.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            None | Some("") => {
                match wf_cli_shared::turn::next_thinking_level(current, &supported) {
                    Some(next) => {
                        self.thinking_level = Some(next);
                        self.record_switch(format!("thinking -> {next}"));
                        output::diag_line(&format!(
                            "thinking: {next} · takes effect next turn; queued prompts keep submit-time settings"
                        ));
                    }
                    None => output::diag_line("thinking: no level available for this profile"),
                }
            }
            Some("show") => {
                let label = match (self.thinking_level, effective) {
                    (None, _) => "profile default".to_string(),
                    (Some(want), Some(have)) if want == have => want.to_string(),
                    (Some(want), Some(have)) => format!("{have} (want {want})"),
                    (Some(want), None) => want.to_string(),
                };
                output::diag_line(&format!(
                    "thinking: {label} · supported by {profile_label}: {supported_text}"
                ));
            }
            Some("clear" | "default") => {
                self.thinking_level = None;
                self.record_switch("thinking -> profile default".to_string());
                output::diag_line("thinking: profile default · takes effect next turn");
            }
            Some(other) => match wf_cli_shared::turn::parse_thinking_level_arg(other) {
                Some(level) if supported.contains(&level) => {
                    self.thinking_level = Some(level);
                    self.record_switch(format!("thinking -> {level}"));
                    output::diag_line(&format!("thinking: {level} · takes effect next turn"));
                }
                Some(level) => output::diag_line(&format!(
                    "thinking level {level} not supported by {profile_label}; supported: {supported_text}"
                )),
                None => output::diag_line(&format!(
                    "unknown thinking level '{other}'; expected one of: {supported_text} (or clear)"
                )),
            },
        }
    }
}

/// Minimal percent-encoding for a path segment (ids are usually plain).
fn urlencode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
