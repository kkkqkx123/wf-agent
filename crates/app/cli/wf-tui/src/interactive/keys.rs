//! Keyboard input handling for the interactive session controller.
//!
//! One `impl` block over [`InteractiveController`] covering the input
//! responsibility: dispatching a key to the active footer view (prompt,
//! approval, or question), the always-available scrollback scrolling, and the
//! Ctrl-C double-press exit. These methods mutate controller state directly;
//! rendering and event draining live in the sibling modules.

use serde_json::Value;

use tui_core::panel_select::Motion;

use crate::approval_overlay::ApprovalChoice;
use crate::footer::{FooterRoute, FooterView};
use crate::interactive::anchors::{first_line_label, AnchorKind};
use crate::interactive::{InteractiveAction, InteractiveController, InteractiveEvent};
use crate::keymap::{CKey, Key, KeyAction, KeymapContext};
use crate::prompt_update_overlay::{outcome_for_action, PromptUpdateOutcome, PromptUpdateView};
use crate::question_overlay::QuestionOutcome;
use crate::terminal::PressOutcome;
use crate::transcript::{HistoryLine, Role};

impl InteractiveController {
    /// Handle one key while the session screen is active.
    pub fn handle_key(&mut self, key: Key) -> InteractiveAction {
        if key.ctrl && key.code == CKey::Char('c') {
            if self.footer.view == FooterView::Prompt
                && self.footer.route.owns_composer_input()
                && !self.footer.composer.search_active()
                && self.footer.composer.has_selection()
            {
                self.copy_composer_selection();
                return InteractiveAction::Continue;
            }
            return self.arm_exit();
        }

        if key.ctrl
            && !key.alt
            && matches!(key.code, CKey::Char('x') | CKey::Char('X'))
            && self.footer.view == FooterView::Prompt
            && self.footer.route.owns_composer_input()
            && !self.footer.composer.search_active()
        {
            self.cut_composer_selection();
            return InteractiveAction::Continue;
        }

        // Composer selection owns Shift motion while no transcript
        // selection exists; once a transcript selection is active its
        // chords keep precedence below.
        let composer_owns_selection = self.footer.view == FooterView::Prompt
            && self.footer.route.owns_composer_input()
            && !self.footer.composer.search_active()
            && !self.footer.composer.is_empty()
            && !self.has_transcript_selection();
        if composer_owns_selection && key.shift && !key.ctrl && !key.alt {
            let width = self.last_layout_width.max(1);
            let handled = match key.code {
                CKey::Left => {
                    self.footer.composer.select_left();
                    true
                }
                CKey::Right => {
                    self.footer.composer.select_right();
                    true
                }
                CKey::Home => {
                    self.footer.composer.select_home();
                    true
                }
                CKey::End => {
                    self.footer.composer.select_end();
                    true
                }
                CKey::Up => {
                    self.footer.composer.select_up(width);
                    true
                }
                CKey::Down => {
                    self.footer.composer.select_down(width);
                    true
                }
                _ => false,
            };
            if handled {
                return InteractiveAction::Continue;
            }
        }
        if composer_owns_selection && key.code == CKey::Esc && self.footer.composer.has_selection()
        {
            self.footer.composer.clear_selection();
            return InteractiveAction::Continue;
        }

        // Keyboard selection works without mouse capture: shift chords move
        // a logical selection cursor over the transcript, Ctrl+A selects the
        // whole transcript and Esc drops an existing selection. These run
        // before the scroll and view dispatch so Shift+PageUp/PageDown grow
        // the selection instead of paging the viewport alone.
        if self.transcript_selection_keys_active() {
            if let Some(action) = self.handle_transcript_selection_key(key) {
                return action;
            }
        }

        // Clipboard-read paste owns Ctrl+V only inside the composer
        // routes; everywhere else the chord keeps its tool-viewer
        // meaning below.
        if key.ctrl
            && !key.alt
            && matches!(key.code, CKey::Char('v') | CKey::Char('V'))
            && self.footer.view == FooterView::Prompt
            && self.footer.route.owns_composer_input()
            && !self.footer.composer.search_active()
        {
            self.request_clipboard_read();
            return InteractiveAction::Continue;
        }

        // Scrolling belongs to the scrollback regardless of the active footer
        // view (a prompt, an approval or a question all leave history above).
        // Tool-output keys are transcript context too: Ctrl+O toggles the
        // most recent expandable block, Ctrl+V opens its full output,
        // Ctrl+D cycles the detail level, Ctrl+E expands or collapses all,
        // Ctrl+G jumps between sub-agent start rows newest-first, Ctrl+U
        // cycles todo updates, Ctrl+F cycles tool failures, Ctrl+N cycles
        // checkpoints, Ctrl+X cycles human decisions, Ctrl+I lists the anchor
        // timeline, Alt+N/Alt+P move to the next/previous anchor (Alt+P also
        // reaches user prompts; Ctrl+P opens the shell command palette).
        // High level expands retrieval bodies by default and can flood the
        // transcript on large reads; prefer medium for daily use and switch
        // to high only when inspecting retrieval behavior.
        match key.code {
            CKey::End if key.ctrl && !key.alt => {
                self.jump_to_latest();
                return InteractiveAction::Continue;
            }
            CKey::Home if key.ctrl && !key.alt => {
                self.jump_to_oldest();
                return InteractiveAction::Continue;
            }
            CKey::End if !key.ctrl && !key.alt => {
                if self.footer.view != FooterView::Prompt
                    || !self.footer.route.owns_composer_input()
                    || (!self.footer.composer.search_active() && self.footer.composer.is_empty())
                {
                    self.jump_to_latest();
                    return InteractiveAction::Continue;
                }
            }
            CKey::PageUp => {
                self.scroll_history_up();
                return InteractiveAction::Continue;
            }
            CKey::PageDown => {
                self.scroll_history_down();
                return InteractiveAction::Continue;
            }
            CKey::Char('o') | CKey::Char('O') if key.ctrl && !key.alt => {
                self.toggle_last_tool_block();
                return InteractiveAction::Continue;
            }
            CKey::Char('v') | CKey::Char('V') if key.ctrl && !key.alt => {
                self.request_last_tool_viewer();
                return InteractiveAction::Continue;
            }
            CKey::Char('d') | CKey::Char('D') if key.ctrl && !key.alt => {
                self.cycle_detail_level();
                return InteractiveAction::Continue;
            }
            CKey::Char('e') | CKey::Char('E') if key.ctrl && !key.alt => {
                self.toggle_all_tool_blocks();
                return InteractiveAction::Continue;
            }
            CKey::Char('g') | CKey::Char('G') if key.ctrl && !key.alt => {
                self.jump_to_subagent();
                return InteractiveAction::Continue;
            }
            CKey::Char('u') | CKey::Char('U') if key.ctrl && !key.alt => {
                self.jump_to_anchor_kind(AnchorKind::TodoUpdate);
                return InteractiveAction::Continue;
            }
            CKey::Char('f') | CKey::Char('F') if key.ctrl && !key.alt => {
                self.jump_to_anchor_kind(AnchorKind::ToolFailure);
                return InteractiveAction::Continue;
            }
            CKey::Char('n') | CKey::Char('N') if key.ctrl && !key.alt => {
                self.jump_to_anchor_kind(AnchorKind::Checkpoint);
                return InteractiveAction::Continue;
            }
            CKey::Char('x') | CKey::Char('X') if key.ctrl && !key.alt => {
                self.jump_to_anchor_kind(AnchorKind::Decision);
                return InteractiveAction::Continue;
            }
            CKey::Char('i') | CKey::Char('I') if key.ctrl && !key.alt => {
                self.list_anchors();
                return InteractiveAction::Continue;
            }
            CKey::Char('n') | CKey::Char('N') if key.alt && !key.ctrl => {
                self.jump_to_next_anchor();
                return InteractiveAction::Continue;
            }
            CKey::Char('p') | CKey::Char('P') if key.alt && !key.ctrl => {
                self.jump_to_prev_anchor();
                return InteractiveAction::Continue;
            }
            // Cycle the nested agent-loop selection without leaving the
            // composer, mirroring the anchor-jump shortcut style.
            CKey::Char('l') | CKey::Char('L') if key.alt && !key.ctrl => {
                self.cycle_nested_target();
                return InteractiveAction::Continue;
            }
            CKey::Char('y') | CKey::Char('Y') if key.ctrl && !key.alt => {
                let yanked = self.footer.view == FooterView::Prompt
                    && self.footer.route.owns_composer_input()
                    && !self.footer.composer.search_active()
                    && self.footer.composer.yank();
                if yanked {
                    self.sync_mention_route();
                } else {
                    self.request_copy_default();
                }
                return InteractiveAction::Continue;
            }
            _ => {}
        }

        match self.footer.view {
            FooterView::Permission => self.handle_approval_key(key),
            FooterView::Question => self.handle_question_key(key),
            FooterView::PromptUpdate => self.handle_prompt_update_key(key),
            FooterView::Prompt => self.handle_prompt_key(key),
        }
    }

    /// Arm the Ctrl-C double-press exit: first press warns, second exits.
    /// Esc during a running turn shares this channel (see
    /// [`Self::handle_empty_esc`]) so exit arming stays in one place.
    pub(crate) fn arm_exit(&mut self) -> InteractiveAction {
        let now_ms = self.now_ms();
        match self.exit_tracker.press(now_ms) {
            PressOutcome::SecondPress => InteractiveAction::Exit,
            PressOutcome::FirstPress => {
                self.pending_scroll.push(HistoryLine::new_role(
                    "Press Ctrl-C again within 5s to exit the session.".to_string(),
                    Role::Warning,
                ));
                InteractiveAction::Continue
            }
        }
    }

    /// Handle Esc with the composer focused and no panel, search or
    /// selection owning the key. Priority: a running turn reuses the exit
    /// arming channel; non-empty input resets double-Esc arming and is
    /// otherwise ignored; empty input feeds the double-Esc tracker which
    /// dispatches the configured action on the second press.
    pub(crate) fn handle_empty_esc(&mut self) -> InteractiveAction {
        if self.is_processing() {
            self.escape_tracker.reset();
            return self.arm_exit();
        }
        if !self.composer_empty() {
            self.escape_tracker.reset();
            return InteractiveAction::Continue;
        }
        let action = crate::tui::input_classify::load_double_escape_action();
        self.dispatch_double_escape(action, self.now_ms())
    }

    /// Dispatch a double-Esc press with an explicit clock for testing.
    /// The first press inside the window only arms; the second dispatches.
    /// `Off` never arms so disabled configuration stays fully inert.
    pub(crate) fn dispatch_double_escape(
        &mut self,
        action: crate::app_config::DoubleEscapeActionName,
        now_ms: u64,
    ) -> InteractiveAction {
        use crate::app_config::DoubleEscapeActionName as Configured;
        if action == Configured::Off {
            return InteractiveAction::Continue;
        }
        match self.escape_tracker.press(now_ms) {
            PressOutcome::SecondPress => match action {
                Configured::Tree => InteractiveAction::OpenSessionTree,
                Configured::Fork => InteractiveAction::ForkLatest,
                Configured::Off => InteractiveAction::Continue,
            },
            PressOutcome::FirstPress => InteractiveAction::Continue,
        }
    }

    /// Route one key to transcript selection when it uses a selection chord.
    /// Returns `None` for every other key so ordinary scrolling, prompt
    /// editing and panel navigation stay untouched.
    pub(crate) fn handle_transcript_selection_key(
        &mut self,
        key: Key,
    ) -> Option<InteractiveAction> {
        if key.ctrl && !key.alt && matches!(key.code, CKey::Char('a') | CKey::Char('A')) {
            self.select_all_transcript();
            return Some(InteractiveAction::Continue);
        }
        if key.ctrl && !key.alt && matches!(key.code, CKey::Char('y') | CKey::Char('Y')) {
            if self.has_transcript_selection() {
                self.copy_transcript_selection();
                return Some(InteractiveAction::Continue);
            }
            return None;
        }
        if key.shift && !key.ctrl && !key.alt {
            let motion = match key.code {
                CKey::Left => Motion::Left,
                CKey::Right => Motion::Right,
                CKey::Up => Motion::Up,
                CKey::Down => Motion::Down,
                CKey::Home => Motion::LineStart,
                CKey::End => Motion::LineEnd,
                CKey::PageUp => Motion::PageUp(self.transcript_page_rows()),
                CKey::PageDown => Motion::PageDown(self.transcript_page_rows()),
                _ => return None,
            };
            self.extend_transcript_selection(motion);
            return Some(InteractiveAction::Continue);
        }
        if key.code == CKey::Esc && self.has_transcript_selection() {
            self.clear_transcript_selection();
            return Some(InteractiveAction::Continue);
        }
        None
    }

    /// Scroll the scrollback viewport up by one page. When the viewport is
    /// already pinned to the oldest loaded row and the replay is `Partial`,
    /// request the next (older) page instead: the only way to reveal history
    /// behind the loaded window is to load it. Taking manual control abandons
    /// streaming catch-up through a soft invalidation only.
    pub fn scroll_history_up(&mut self) {
        if self.scroll_at_top {
            if self.pager.is_partial() {
                self.request_earlier_page();
            }
            return;
        }
        self.tail_lag = 0;
        self.soft_invalidate();
        self.view_scroll = self.view_scroll.saturating_add(10);
    }

    /// Scroll the scrollback viewport down by one page towards the live tail.
    pub fn scroll_history_down(&mut self) {
        self.tail_lag = 0;
        self.soft_invalidate();
        self.view_scroll = self.view_scroll.saturating_sub(10);
    }

    /// Jump back to the live tail after reading history. Explicit navigation
    /// snaps instantly, abandoning any catch-up slide.
    pub fn jump_to_latest(&mut self) {
        self.view_scroll = 0;
        self.tail_lag = 0;
        self.scroll_at_top = false;
        self.soft_invalidate();
    }

    /// Jump to the oldest loaded row. The offset is pinned beyond the top
    /// and clamped to the laid-out maximum on the next draw, matching the
    /// `End` sentinel convention on the settings screen. A repeat press
    /// while pinned pages earlier history when the replay is partial.
    pub fn jump_to_oldest(&mut self) {
        let was_at_top = self.scroll_at_top;
        self.view_scroll = usize::MAX;
        self.tail_lag = 0;
        self.scroll_at_top = true;
        self.soft_invalidate();
        if was_at_top && self.pager.is_partial() {
            self.request_earlier_page();
        }
    }

    /// Insert a bracketed-paste body into the prompt composer as one whole
    /// string. Only the routes that own the composer accept pastes: the
    /// composer route and the composite mention route. Approval and
    /// question views own their keys, and the exclusive panel routes show
    /// selection lists with no text entry. Returns whether the paste landed.
    pub fn insert_paste(&mut self, text: &str) -> bool {
        if self.footer.view != FooterView::Prompt || !self.footer.route.owns_composer_input() {
            return false;
        }
        let normalized = normalize_paste(text);
        if normalized.is_empty() {
            return false;
        }
        if let Some(specs) = wf_cli_shared::paste_paths::paste_path_specs(&normalized) {
            let notice = self.stage_tui_pasted_paths(&specs);
            self.footer.show_notice(notice);
            return true;
        }
        if self.paste_compact && wf_cli_shared::paste_paths::paste_should_collapse(&normalized) {
            let label = self.register_pasted_part(normalized.trim().to_string());
            self.footer.composer.insert_attachment_label(&label);
            self.sync_mention_route();
            return true;
        }
        self.footer.composer.insert_text(&normalized);
        self.sync_mention_route();
        true
    }

    /// Arm one host clipboard read. A second request while one is in
    /// flight is refused with a notice rather than queued: the user
    /// asked once and the first answer is on its way.
    pub(crate) fn request_clipboard_read(&mut self) {
        if self.pending_clipboard_read.is_some() {
            self.footer
                .show_notice("clipboard read already in progress");
            return;
        }
        self.clipboard_read_ticket = self.clipboard_read_ticket.wrapping_add(1);
        let ticket = self.clipboard_read_ticket;
        let snapshot = self.footer.composer.content().to_string();
        self.pending_clipboard_read = Some((ticket, snapshot));
    }

    /// Dispatch the pending clipboard read to a blocking worker exactly
    /// once. The shell drains this after the event that armed it.
    pub(crate) fn dispatch_clipboard_read(&mut self) {
        if self.clipboard_read_dispatched {
            return;
        }
        let Some((ticket, _)) = self.pending_clipboard_read.as_ref() else {
            return;
        };
        let ticket = *ticket;
        self.clipboard_read_dispatched = true;
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(crate::clipboard::read_clipboard)
                .await
                .unwrap_or_else(|_| Err("clipboard read task failed".to_string()));
            let _ = tx.send(InteractiveEvent::ClipboardRead { ticket, result });
        });
    }

    /// Land one clipboard read. A ticket mismatch is stale and dropped.
    /// If the composer content changed while the read was in flight the
    /// result is discarded with a notice instead of inserting into
    /// edited text. Images stage through the same commit path as path
    /// staging; text re-enters the ordinary paste pipeline.
    pub(crate) fn apply_clipboard_read(
        &mut self,
        ticket: u64,
        result: Result<crate::clipboard::ClipboardRead, String>,
    ) {
        use crate::clipboard::ClipboardRead;
        let snapshot = match self.pending_clipboard_read.as_ref() {
            Some((pending, snapshot)) if *pending == ticket => snapshot.clone(),
            _ => return,
        };
        self.pending_clipboard_read = None;
        self.clipboard_read_dispatched = false;
        if self.footer.composer.content() != snapshot.as_str() {
            self.footer
                .show_notice("clipboard paste discarded: input changed while reading");
            return;
        }
        match result {
            Err(err) => self
                .footer
                .show_notice(format!("clipboard read failed: {err}")),
            Ok(ClipboardRead::Empty) => self.footer.show_notice("clipboard is empty"),
            Ok(ClipboardRead::Image(bytes)) => {
                let notice = self.stage_clipboard_image(&bytes);
                self.footer.show_notice(notice);
            }
            Ok(ClipboardRead::Text(text)) => {
                if !self.insert_paste(&text) {
                    self.footer.show_notice("clipboard is empty");
                }
            }
        }
    }

    pub(crate) fn handle_approval_key(&mut self, key: Key) -> InteractiveAction {
        let Some(choice) = self
            .keymap
            .resolve_action(KeymapContext::Approval, key)
            .and_then(ApprovalChoice::from_action)
        else {
            return InteractiveAction::Continue;
        };
        let answer = self.resolve_approval(choice);
        if let Some(id) = self.pending_approval.take() {
            self.post_approval_answer(&id, answer);
        }
        if let Some(remembered) = choice.remembered() {
            if let Some(view) = self.footer.approval.take() {
                self.remembered.remember(view.request(), remembered);
            }
        }
        self.footer.present(FooterView::Prompt);
        InteractiveAction::Continue
    }

    pub(crate) fn resolve_approval(
        &self,
        choice: ApprovalChoice,
    ) -> crate::approval_overlay::ApprovalAnswer {
        self.footer
            .approval
            .as_ref()
            .map(|view| view.apply(choice))
            .unwrap_or_else(|| {
                crate::approval_overlay::ApprovalAnswer::rejected("no approval view")
            })
    }

    pub(crate) fn handle_question_key(&mut self, key: Key) -> InteractiveAction {
        let Some(question) = self.footer.question.as_ref() else {
            self.footer.present(FooterView::Prompt);
            return InteractiveAction::Continue;
        };
        let Some(action) = self.keymap.resolve_action(KeymapContext::Question, key) else {
            return InteractiveAction::Continue;
        };
        match action {
            KeyAction::Cancel | KeyAction::Back => {
                let outcome = question.cancel();
                self.finish_question(&outcome);
            }
            KeyAction::Select | KeyAction::Submit => {
                let outcome = question.submit();
                self.finish_question(&outcome);
            }
            KeyAction::Pick(index) => {
                if let Some(question) = self.footer.question.as_mut() {
                    let _ = question.pick(index);
                }
            }
            _ => {}
        }
        InteractiveAction::Continue
    }

    pub(crate) fn finish_question(&mut self, outcome: &QuestionOutcome) {
        let Some(question) = self.footer.question.take() else {
            return;
        };
        let answer = question.answer_text(outcome);
        let response = question.response_value(outcome);
        let interaction_id = question.interaction_id().to_string();
        self.flush_activity();
        let mut rows = vec![HistoryLine::new_role(format!("◆ {answer}"), Role::Accent)];
        self.assign_seq(&mut rows);
        let seq = rows.first().map(|row| row.seq_no()).unwrap_or(0);
        self.record_anchor(
            AnchorKind::Decision,
            &format!("decision-{seq}"),
            first_line_label(&answer, 60),
            seq,
        );
        self.pending_scroll.extend(rows);
        self.send_question_reply(&interaction_id, response);
        self.footer.present(FooterView::Prompt);
    }

    pub(crate) fn send_question_reply(&self, interaction_id: &str, response: Value) {
        if interaction_id.is_empty() {
            return;
        }
        let client = self.client.clone();
        let tx = self.tx.clone();
        let id = interaction_id.to_string();
        let body = serde_json::json!({"response_data": response});
        tokio::spawn(async move {
            if let Err(err) = client
                .post_json::<_, serde_json::Value>(
                    &format!("/api/v1/interactions/{id}/respond"),
                    &body,
                )
                .await
            {
                let _ = tx.send(InteractiveEvent::Notice(format!(
                    "question respond failed: {err}"
                )));
            }
        });
    }

    pub(crate) fn handle_prompt_update_key(&mut self, key: Key) -> InteractiveAction {
        if self.footer.prompt_update.is_none() {
            self.footer.present(FooterView::Prompt);
            return InteractiveAction::Continue;
        }
        let Some(action) = self.keymap.resolve_action(KeymapContext::PromptUpdate, key) else {
            return InteractiveAction::Continue;
        };
        match action {
            KeyAction::ToggleDiff => {
                if let Some(view) = self.footer.prompt_update.as_ref() {
                    self.viewer_request =
                        Some(crate::interactive::tool_blocks::ToolViewerRequest {
                            title: view.diff_title(),
                            content: view.unified_diff_text(),
                            is_diff: true,
                        });
                }
            }
            _ => {
                if let Some(outcome) = outcome_for_action(action) {
                    self.finish_prompt_update(outcome);
                }
            }
        }
        InteractiveAction::Continue
    }

    pub(crate) fn finish_prompt_update(&mut self, outcome: PromptUpdateOutcome) {
        let Some(view) = self.footer.prompt_update.take() else {
            return;
        };
        let answer = view.answer_text(outcome);
        let response = PromptUpdateView::response_value(outcome);
        let interaction_id = view.interaction_id().to_string();
        self.flush_activity();
        let mut rows = vec![HistoryLine::new_role(format!("◆ {answer}"), Role::Accent)];
        self.assign_seq(&mut rows);
        let seq = rows.first().map(|row| row.seq_no()).unwrap_or(0);
        self.record_anchor(
            AnchorKind::Decision,
            &format!("decision-{seq}"),
            first_line_label(&answer, 60),
            seq,
        );
        self.pending_scroll.extend(rows);
        self.send_question_reply(&interaction_id, response);
        self.footer.present(FooterView::Prompt);
    }

    pub(crate) fn handle_prompt_key(&mut self, key: Key) -> InteractiveAction {
        // Panel routes own the keys: the panel branch runs before the
        // composer branch so an open panel never leaks text into the
        // composer.
        if self.footer.route != FooterRoute::Composer {
            return self.handle_panel_key(key);
        }
        // An open reverse search owns the prompt keys first (menu/panel
        // routes keep their own Up/Down; approval/question never reach here).
        if self.footer.composer.search_active() {
            if key.ctrl && !key.alt && matches!(key.code, CKey::Char('r') | CKey::Char('R')) {
                self.footer.composer.search_older();
                return InteractiveAction::Continue;
            }
            match key.code {
                CKey::Up if !key.ctrl && !key.alt && !key.shift => {
                    if self.footer.composer.search_match_count() > 0 {
                        self.footer.composer.search_older();
                    } else {
                        self.footer.composer.search_accept();
                        self.footer.composer.history_prev();
                    }
                    return InteractiveAction::Continue;
                }
                CKey::Down if !key.ctrl && !key.alt && !key.shift => {
                    if self.footer.composer.search_match_count() > 0 {
                        self.footer.composer.search_newer();
                    } else {
                        self.footer.composer.search_accept();
                        self.footer.composer.history_next();
                    }
                    return InteractiveAction::Continue;
                }
                CKey::Enter if !key.ctrl && !key.alt => {
                    // Accept only; a second Enter sends.
                    self.footer.composer.search_accept();
                    return InteractiveAction::Continue;
                }
                CKey::Esc => {
                    self.footer.composer.search_cancel();
                    return InteractiveAction::Continue;
                }
                CKey::Backspace if !key.ctrl && !key.alt => {
                    self.footer.composer.search_backspace();
                    return InteractiveAction::Continue;
                }
                CKey::Delete if !key.alt => {
                    // Plain Delete is a no-op while searching; forget the
                    // lit match instead so junk stays out of later queries.
                    self.forget_pointed_history();
                    return InteractiveAction::Continue;
                }
                CKey::Char(c) if !key.ctrl && !key.alt => {
                    self.footer.composer.search_push_char(c);
                    return InteractiveAction::Continue;
                }
                _ => {
                    // Any other key takes the lit entry, then does its
                    // ordinary job against the accepted text.
                    self.footer.composer.search_accept();
                }
            }
        }
        match key.code {
            CKey::Esc if !key.ctrl && !key.alt => {
                return self.handle_empty_esc();
            }
            CKey::Enter => {
                // Shift+Enter inserts a newline inside the input; plain Enter
                // and Ctrl+Enter submit. Without keyboard enhancement the
                // terminal never reports the shift modifier, so behavior
                // falls back to plain submit automatically.
                if key.shift && !key.ctrl && !key.alt {
                    self.footer.composer.insert_text("\n");
                    return InteractiveAction::Continue;
                }
                // Expand collapsed paste bodies before submit so the
                // history entry and the sent turn both carry the real
                // text, never the placeholder.
                let draft = self.footer.composer.content().to_string();
                let expanded = self.expand_pasted_parts(&draft);
                if expanded != draft {
                    self.footer.composer.set_text(&expanded);
                }
                let text = self.footer.composer.submit().unwrap_or_default();
                self.pasted_parts.clear();
                if self.handle_copy_command(&text) {
                    return InteractiveAction::Continue;
                }
                if let Some(action) = self.handle_command_line(&text) {
                    return action;
                }
                if !text.trim().is_empty() {
                    self.flush_activity();
                    let mut rows = vec![HistoryLine::new_role(format!("❯ {text}"), Role::Accent)];
                    self.assign_seq(&mut rows);
                    let seq = rows.first().map(|row| row.seq_no()).unwrap_or(0);
                    self.record_anchor(
                        AnchorKind::UserPrompt,
                        &format!("prompt-{seq}"),
                        first_line_label(text.trim(), 60),
                        seq,
                    );
                    self.pending_scroll.extend(rows);
                    self.submit_prompt(text.trim().to_string());
                }
            }
            CKey::Up if !key.ctrl && !key.alt && !key.shift => {
                self.move_composer_up();
            }
            CKey::Down if !key.ctrl && !key.alt && !key.shift => {
                self.move_composer_down();
            }
            CKey::Right if !key.ctrl && !key.alt => {
                if !self.footer.composer.accept_ghost() && !self.accept_plugin_completion() {
                    self.footer.composer.move_right();
                }
            }
            CKey::End if !key.ctrl && !key.alt => {
                if !self.footer.composer.accept_ghost() && !self.accept_plugin_completion() {
                    self.footer.composer.end();
                }
            }
            CKey::Char('r') | CKey::Char('R') if key.ctrl && !key.alt => {
                self.footer.composer.begin_search();
            }
            CKey::Backspace if key.alt && !key.ctrl => {
                self.footer.composer.delete_prev_word();
                self.prune_staged_to_composer();
                self.sync_mention_route();
            }
            CKey::Backspace => {
                self.footer.composer.backspace();
                self.prune_staged_to_composer();
                self.sync_mention_route();
            }
            CKey::Delete if key.ctrl && !key.alt => {
                if self.forget_pointed_history() {
                    return InteractiveAction::Continue;
                }
                self.footer.composer.delete_forward();
                self.prune_staged_to_composer();
                self.sync_mention_route();
            }
            CKey::Delete => {
                self.footer.composer.delete_forward();
                self.prune_staged_to_composer();
                self.sync_mention_route();
            }
            CKey::Char('d') | CKey::Char('D') if key.alt && !key.ctrl => {
                self.footer.composer.delete_next_word();
                self.prune_staged_to_composer();
                self.sync_mention_route();
            }
            CKey::Char('k') | CKey::Char('K') if key.ctrl && !key.alt => {
                self.footer.composer.delete_to_end_of_line();
                self.prune_staged_to_composer();
                self.sync_mention_route();
            }
            CKey::Char('u') | CKey::Char('U') if key.ctrl && key.shift && !key.alt => {
                self.footer.composer.clear_all();
                self.prune_staged_to_composer();
                self.sync_mention_route();
            }
            CKey::Char('u') | CKey::Char('U') if key.ctrl && !key.alt => {
                self.footer.composer.delete_to_start_of_line();
                self.prune_staged_to_composer();
                self.sync_mention_route();
            }
            CKey::Char('w') | CKey::Char('W') if key.ctrl && !key.alt => {
                self.footer.composer.delete_prev_word();
                self.prune_staged_to_composer();
                self.sync_mention_route();
            }
            CKey::Left => self.footer.composer.move_left(),
            CKey::Home => self.footer.composer.home(),
            CKey::Char(c) if !key.ctrl && !key.alt => {
                // `/` opens the command palette when the composer is empty;
                // anywhere else it is ordinary text.
                if c == '/' && self.footer.composer.is_empty() {
                    self.open_command_panel();
                    return InteractiveAction::Continue;
                }
                self.footer.composer.insert_char(c);
                self.sync_mention_route();
            }
            _ => {}
        }
        InteractiveAction::Continue
    }

    /// Shared Up semantics: single-row input keeps legacy pure history;
    /// multiline input moves the cursor until the first visual row, jumps
    /// to the buffer start, then walks history.
    pub(crate) fn move_composer_up(&mut self) {
        self.footer.composer.clear_selection();
        let width = self.last_layout_width.max(1);
        if self.footer.composer.visual_row_count(width) <= 1 {
            self.footer.composer.history_prev();
            return;
        }
        if !self.footer.composer.is_on_first_visual_row(width) {
            self.footer.composer.move_up(width);
            return;
        }
        if !self.footer.composer.is_at_start() {
            self.footer.composer.home();
            return;
        }
        self.footer.composer.history_prev();
    }

    /// Forget the history entry the composer currently points at: the lit
    /// reverse-search match when searching, else the browsed entry.
    /// Shows a notice and returns whether anything was removed.
    pub(crate) fn forget_pointed_history(&mut self) -> bool {
        match self.footer.composer.forget_pointed() {
            Some((number, entry)) => {
                self.footer.show_notice(format!(
                    "forgot history entry {number}: {}",
                    first_line_label(&entry, 60)
                ));
                true
            }
            None => false,
        }
    }

    /// Shared Down semantics, symmetric to [`Self::move_composer_up`].
    pub(crate) fn move_composer_down(&mut self) {
        self.footer.composer.clear_selection();
        let width = self.last_layout_width.max(1);
        if self.footer.composer.visual_row_count(width) <= 1 {
            self.footer.composer.history_next();
            return;
        }
        if !self.footer.composer.is_on_last_visual_row(width) {
            self.footer.composer.move_down(width);
            return;
        }
        if !self.footer.composer.is_at_end() {
            self.footer.composer.end();
            return;
        }
        self.footer.composer.history_next();
    }
}

/// Normalize a bracketed-paste body for insertion: terminals wrap lines as
/// CRLF, and the composer treats LF as the row separator.
pub(crate) fn normalize_paste(text: &str) -> String {
    wf_cli_shared::paste_paths::sanitize_pasted_text(text)
}

#[cfg(test)]
mod tests {
    use super::normalize_paste;
    use crate::app_config::DoubleEscapeActionName;
    use crate::approval_overlay::ApprovalChoice;
    use crate::interactive::InteractiveAction;
    use crate::keymap::{CKey, Key};
    use crate::reducer::Phase;

    pub(crate) async fn empty_controller() -> crate::interactive::InteractiveController {
        let client = wf_client::WfClient::new(wf_client::ClientConfig::new("http://127.0.0.1:1"));
        crate::interactive::InteractiveController::start(client, "exec".into()).await
    }

    #[test]
    pub(crate) fn approval_choice_from_key() {
        assert_eq!(
            ApprovalChoice::from_action(crate::keymap::KeyAction::Approve),
            Some(ApprovalChoice::Approve)
        );
        assert!(Key::ctrl(CKey::Char('c')).ctrl);
    }

    #[test]
    pub(crate) fn paste_normalization_folds_carriage_returns() {
        assert_eq!(normalize_paste("a\r\nb\rc"), "a\nb\nc");
        assert_eq!(normalize_paste("\u{1b}[31mx\u{1b}[0m"), "x");
        assert_eq!(normalize_paste("plain"), "plain");
        assert_eq!(normalize_paste(""), "");
    }

    #[tokio::test]
    pub(crate) async fn double_esc_with_empty_composer_opens_the_tree() {
        let mut ctl = empty_controller().await;
        assert!(ctl.footer.composer.is_empty());
        let first = ctl.dispatch_double_escape(DoubleEscapeActionName::Tree, 1_000);
        assert!(matches!(first, InteractiveAction::Continue));
        let second = ctl.dispatch_double_escape(DoubleEscapeActionName::Tree, 1_200);
        assert!(matches!(second, InteractiveAction::OpenSessionTree));
    }

    #[tokio::test]
    pub(crate) async fn double_esc_fork_action_branches() {
        let mut ctl = empty_controller().await;
        assert!(matches!(
            ctl.dispatch_double_escape(DoubleEscapeActionName::Fork, 1_000),
            InteractiveAction::Continue
        ));
        assert!(matches!(
            ctl.dispatch_double_escape(DoubleEscapeActionName::Fork, 1_400),
            InteractiveAction::ForkLatest
        ));
    }

    #[tokio::test]
    pub(crate) async fn double_esc_off_stays_inert() {
        let mut ctl = empty_controller().await;
        for now in [1_000, 1_100, 1_200] {
            assert!(matches!(
                ctl.dispatch_double_escape(DoubleEscapeActionName::Off, now),
                InteractiveAction::Continue
            ));
        }
    }

    #[tokio::test]
    pub(crate) async fn double_esc_window_expiry_rearms() {
        let mut ctl = empty_controller().await;
        assert!(matches!(
            ctl.dispatch_double_escape(DoubleEscapeActionName::Tree, 1_000),
            InteractiveAction::Continue
        ));
        // Past the 500 ms window the next press arms again instead of firing.
        assert!(matches!(
            ctl.dispatch_double_escape(DoubleEscapeActionName::Tree, 2_000),
            InteractiveAction::Continue
        ));
        assert!(matches!(
            ctl.dispatch_double_escape(DoubleEscapeActionName::Tree, 2_100),
            InteractiveAction::OpenSessionTree
        ));
    }

    #[tokio::test]
    pub(crate) async fn esc_with_text_resets_double_esc_arming() {
        let mut ctl = empty_controller().await;
        ctl.footer.composer.insert_char('x');
        let action = ctl.handle_empty_esc();
        assert!(matches!(action, InteractiveAction::Continue));
        // The armed press from before the typing must not leak through once
        // the composer is empty again: the next Esc only arms.
        ctl.footer.composer.set_text("");
        let action = ctl.handle_empty_esc();
        assert!(matches!(action, InteractiveAction::Continue));
    }

    #[tokio::test]
    pub(crate) async fn esc_while_processing_arms_exit_like_ctrl_c() {
        let mut ctl = empty_controller().await;
        ctl.footer.state.phase = Phase::Streaming;
        // First Esc arms, second Esc exits: the shared Ctrl-C channel.
        assert!(matches!(
            ctl.handle_empty_esc(),
            InteractiveAction::Continue
        ));
        assert!(matches!(ctl.handle_empty_esc(), InteractiveAction::Exit));
    }
}
