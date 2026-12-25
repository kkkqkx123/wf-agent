//! Keyboard input handling for the interactive session controller.
//!
//! One `impl` block over [`InteractiveController`] covering the input
//! responsibility: dispatching a key to the active footer view (prompt,
//! approval, or question), the always-available scrollback scrolling, and the
//! Ctrl-C double-press exit. These methods mutate controller state directly;
//! rendering and event draining live in the sibling modules.

use tui_core::panel_select::Motion;

use crate::approval_overlay::ApprovalChoice;
use crate::footer::{FooterRoute, FooterView};
use crate::interactive::anchors::{first_line_label, AnchorKind};
use crate::interactive::{InteractiveAction, InteractiveController, InteractiveEvent};
use crate::keymap::{CKey, Key, KeyAction, KeymapContext};
use crate::prompt_update_overlay::{outcome_for_action, PromptUpdateOutcome, PromptUpdateView};
use crate::question_overlay::QuestionOutcome;
use crate::terminal::PressOutcome;
use crate::transcript::{EntryKind, HistoryLine, Role};

impl InteractiveController {
    /// Handle one key while the session screen is active.
    pub fn handle_key(&mut self, key: Key) -> InteractiveAction {
        // Ctrl-Q is the global QuitApp chord (app.quit binding): it
        // exits the whole TUI from every chat state.
        if key.ctrl && key.code == CKey::Char('q') {
            return InteractiveAction::QuitApp;
        }
        if key.ctrl && key.code == CKey::Char('c') {
            if self.footer.view == FooterView::Prompt
                && self.footer.route.owns_composer_input()
                && !self.footer.composer.search_active()
                && self.footer.composer.has_selection()
            {
                self.copy_composer_selection();
                return InteractiveAction::Continue;
            }
            // The registered Interrupt action (app.interrupt, Ctrl-C):
            // while a turn runs it cancels the turn; idle, a double
            // press arms the close-tab exit instead.
            if self.is_processing() {
                self.cancel_active_turn();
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
            let width = self.composer_width();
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
                    "Press Ctrl-C again within 5s to close this tab.".to_string(),
                    Role::Warning,
                ));
                InteractiveAction::Continue
            }
        }
    }

    /// Handle Esc with the composer focused and no panel, search or
    /// selection owning the key. Priority: a running turn cancels on a
    /// single press; non-empty input resets double-Esc arming and is
    /// otherwise ignored; empty input feeds the double-Esc tracker which
    /// dispatches the configured action on the second press.
    pub(crate) fn handle_empty_esc(&mut self) -> InteractiveAction {
        if self.is_processing() {
            self.escape_tracker.reset();
            self.exit_tracker.reset();
            self.cancel_active_turn();
            return InteractiveAction::Continue;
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
    /// Rows one PageUp/PageDown moves: the real viewport from the last
    /// frame (minus one row of context), falling back to the historical
    /// constant before the first draw.
    pub(crate) fn page_step(&self) -> usize {
        let rows = usize::from(self.frame_layout.viewport_rows);
        if rows == 0 {
            10
        } else {
            rows.saturating_sub(1).max(1)
        }
    }

    pub fn scroll_history_up(&mut self) {
        if self.scroll_at_top {
            if self.pager.is_partial() {
                self.request_earlier_page();
            }
            return;
        }
        self.tail_lag = 0;
        self.soft_invalidate();
        let step = self.page_step();
        self.view_scroll = self.view_scroll.saturating_add(step);
    }

    /// Scroll the scrollback viewport down by one page towards the live tail.
    pub fn scroll_history_down(&mut self) {
        self.tail_lag = 0;
        self.soft_invalidate();
        let step = self.page_step();
        self.view_scroll = self.view_scroll.saturating_sub(step);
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
        use crate::interactive::{BlockerItem, BlockerState};
        let Some(choice) = self
            .keymap
            .resolve_action(KeymapContext::Approval, key)
            .and_then(ApprovalChoice::from_action)
        else {
            return InteractiveAction::Continue;
        };
        let (interaction_id, submitting) = match self.blockers.front() {
            Some(BlockerItem::Approval {
                interaction_id,
                state,
                ..
            }) => (interaction_id.clone(), *state == BlockerState::Submitting),
            _ => {
                self.sync_blocker_view();
                return InteractiveAction::Continue;
            }
        };
        if submitting {
            return InteractiveAction::Continue;
        }
        let answer = self.resolve_approval(choice);
        let response = answer.into_response_value();
        let remembered = choice.remembered();
        if let Some(BlockerItem::Approval {
            response: slot,
            remember,
            state,
            ..
        }) = self.blockers.front_mut()
        {
            *slot = Some(response.clone());
            *remember = remembered;
            *state = BlockerState::Submitting;
        }
        self.spawn_approval_answer(&interaction_id, response);
        self.sync_blocker_view();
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

    /// Draft editing keys for the head question: printable characters
    /// (except digits while options can be picked), backspace/delete
    /// and cursor motion all edit the free-form draft. Returns true
    /// when the key was consumed as editing.
    pub(crate) fn handle_question_edit_key(&mut self, key: Key) -> bool {
        use crate::interactive::BlockerItem;
        let Some(head) = self.blockers.front_mut() else {
            return false;
        };
        let view = match head {
            BlockerItem::Question { view, .. } | BlockerItem::PluginDialog { view, .. } => view,
            _ => return false,
        };
        if !view.allow_custom() {
            return false;
        }
        match key.code {
            CKey::Char(c) if !key.ctrl && !key.alt => {
                // Digits pick options while options exist; they only
                // type into the draft for option-free questions.
                if ('1'..='9').contains(&c) && !view.options().is_empty() {
                    return false;
                }
                view.draft_insert(c);
                true
            }
            CKey::Backspace => {
                view.draft_backspace();
                true
            }
            CKey::Delete => {
                view.draft_delete();
                true
            }
            CKey::Left => {
                view.draft_left();
                true
            }
            CKey::Right => {
                view.draft_right();
                true
            }
            CKey::Home => {
                view.draft_home();
                true
            }
            CKey::End => {
                view.draft_end();
                true
            }
            _ => false,
        }
    }

    pub(crate) fn handle_question_key(&mut self, key: Key) -> InteractiveAction {
        use crate::interactive::{BlockerItem, BlockerState};
        if self.handle_question_edit_key(key) {
            self.sync_blocker_view();
            return InteractiveAction::Continue;
        }
        let Some(action) = self.keymap.resolve_action(KeymapContext::Question, key) else {
            return InteractiveAction::Continue;
        };
        let head_state = self.blockers.front().map(|head| head.state());
        match action {
            KeyAction::Cancel | KeyAction::Back => {
                if head_state != Some(BlockerState::Submitting) {
                    self.submit_question_outcome(QuestionOutcome::Cancelled);
                }
            }
            KeyAction::Select | KeyAction::Submit => {
                if head_state == Some(BlockerState::Submitting) {
                    return InteractiveAction::Continue;
                }
                // Enter with no picks and a blank draft refuses rather
                // than submitting an empty custom answer.
                let refuse_empty_draft = match self.blockers.front() {
                    Some(
                        BlockerItem::Question { view, .. } | BlockerItem::PluginDialog { view, .. },
                    ) => {
                        view.picked().is_empty() && view.allow_custom() && !view.draft_submittable()
                    }
                    _ => false,
                };
                if refuse_empty_draft {
                    self.footer
                        .show_notice("type a custom answer first, or pick an option");
                    return InteractiveAction::Continue;
                }
                let outcome = match self.blockers.front() {
                    Some(
                        BlockerItem::Question { view, .. } | BlockerItem::PluginDialog { view, .. },
                    ) => view.submit(),
                    _ => {
                        self.sync_blocker_view();
                        return InteractiveAction::Continue;
                    }
                };
                self.submit_question_outcome(outcome);
            }
            KeyAction::Pick(index) => {
                if let Some(
                    BlockerItem::Question { view, .. } | BlockerItem::PluginDialog { view, .. },
                ) = self.blockers.front_mut()
                {
                    let _ = view.pick(index);
                }
                self.sync_blocker_view();
            }
            _ => {}
        }
        InteractiveAction::Continue
    }

    /// Echo a question answer into the scrollback and submit it through
    /// the blocker queue. Server questions post with a receipt (the
    /// item pops on success, stays failed on error); plugin dialogs
    /// complete locally and queue their mapped outcome for the host.
    pub(crate) fn submit_question_outcome(&mut self, outcome: QuestionOutcome) {
        use crate::interactive::BlockerItem;
        let snapshot = match self.blockers.front() {
            Some(BlockerItem::Question {
                interaction_id,
                view,
                ..
            }) => (
                interaction_id.clone(),
                view.answer_text(&outcome),
                view.response_value(&outcome),
                None,
            ),
            Some(BlockerItem::PluginDialog { pending, view, .. }) => (
                view.interaction_id().to_string(),
                view.answer_text(&outcome),
                view.response_value(&outcome),
                Some(super::status_dialog::answer_plugin_dialog_from_question(
                    &pending.request,
                    outcome.clone(),
                )),
            ),
            _ => return,
        };
        let (interaction_id, answer, response, plugin_outcome) = snapshot;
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
        if let Some(mapped) = plugin_outcome {
            self.blockers.pop_front();
            self.plugin_dialog_outcomes.push_back(mapped);
            self.sync_blocker_view();
            return;
        }
        if self.begin_blocker_submit(&interaction_id, response.clone()) {
            self.spawn_interaction_answer(&interaction_id, response);
        }
        self.sync_blocker_view();
    }

    pub(crate) fn handle_prompt_update_key(&mut self, key: Key) -> InteractiveAction {
        use crate::interactive::{BlockerItem, BlockerState};
        if !matches!(
            self.blockers.front(),
            Some(BlockerItem::PromptUpdate { .. })
        ) {
            self.sync_blocker_view();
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
                let submitting = matches!(
                    self.blockers.front(),
                    Some(BlockerItem::PromptUpdate {
                        state: BlockerState::Submitting,
                        ..
                    })
                );
                if !submitting {
                    if let Some(outcome) = outcome_for_action(action) {
                        self.submit_prompt_update_outcome(outcome);
                    }
                }
            }
        }
        InteractiveAction::Continue
    }

    /// Echo a prompt-update decision and submit it through the blocker
    /// queue with a receipt.
    pub(crate) fn submit_prompt_update_outcome(&mut self, outcome: PromptUpdateOutcome) {
        use crate::interactive::BlockerItem;
        let snapshot = match self.blockers.front() {
            Some(BlockerItem::PromptUpdate {
                interaction_id,
                view,
                ..
            }) => (
                interaction_id.clone(),
                view.answer_text(outcome),
                PromptUpdateView::response_value(outcome),
            ),
            _ => return,
        };
        let (interaction_id, answer, response) = snapshot;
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
        if self.begin_blocker_submit(&interaction_id, response.clone()) {
            self.spawn_interaction_answer(&interaction_id, response);
        }
        self.sync_blocker_view();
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
                    let mut rows = vec![HistoryLine::new_role(format!("❯ {text}"), Role::Accent)
                        .with_kind(EntryKind::User)];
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

    /// Shared Up semantics: move the cursor up until the first visual
    /// row. On the first row, history browsing starts directly only
    /// when already browsing, the buffer is empty, or the cursor sits
    /// at the buffer start; otherwise the first press just jumps to
    /// the start and a following press browses. History entries always
    /// replace the whole buffer, with the draft stashed for restore.
    /// Composer text width from the last frame layout (the same inner
    /// width the draw path used), so cursor motion wraps exactly where
    /// the input was painted.
    pub(crate) fn composer_width(&self) -> u16 {
        let width = self.frame_layout.composer_inner_width;
        if width == 0 {
            self.last_layout_width.max(1)
        } else {
            width
        }
    }

    /// Whether a wheel notch at (col, row) belongs to the composer:
    /// the cell sits on the input row of the last drawn frame and no
    /// blocker or panel owns the footer. Everywhere else the wheel
    /// scrolls the transcript and never touches the draft, so reading
    /// history cannot switch the input content.
    pub(crate) fn wheel_targets_composer(&self, col: u16, row: u16) -> bool {
        if self.blocker_active() || self.footer.panel.is_some() {
            return false;
        }
        let area = self.frame_layout.input_area;
        col >= area.x
            && col < area.x.saturating_add(area.width)
            && row >= area.y
            && row < area.y.saturating_add(area.height)
    }

    pub(crate) fn move_composer_up(&mut self) {
        self.footer.composer.clear_selection();
        let width = self.composer_width();
        if !self.footer.composer.is_on_first_visual_row(width) {
            self.footer.composer.move_up(width);
            return;
        }
        if self.footer.composer.browsing()
            || self.footer.composer.is_empty()
            || self.footer.composer.is_at_start()
        {
            self.footer.composer.history_prev();
            return;
        }
        self.footer.composer.home();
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

    /// Shared Down semantics, symmetric to [`Self::move_composer_up`]:
    /// on the last visual row, leaving history browsing or restoring
    /// the stashed draft happens directly only when already browsing,
    /// the buffer is empty, or the cursor sits at the buffer end;
    /// otherwise the first press just jumps to the end.
    pub(crate) fn move_composer_down(&mut self) {
        self.footer.composer.clear_selection();
        let width = self.composer_width();
        if !self.footer.composer.is_on_last_visual_row(width) {
            self.footer.composer.move_down(width);
            return;
        }
        if self.footer.composer.browsing()
            || self.footer.composer.is_empty()
            || self.footer.composer.is_at_end()
        {
            self.footer.composer.history_next();
            return;
        }
        self.footer.composer.end();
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
    pub(crate) async fn single_row_up_homes_before_browsing_history() {
        let mut ctl = empty_controller().await;
        // Isolate from entries loaded from the shared prompt history
        // file, which would otherwise be newer than the seeded ones.
        ctl.footer
            .composer
            .set_history_file(std::env::temp_dir().join("wf-keys-test-up-history.txt"));
        ctl.footer.composer.clear_history();
        ctl.footer
            .composer
            .seed_older(vec!["older prompt".into(), "newer prompt".into()]);
        ctl.footer.composer.set_text("draft text");
        // First press only jumps to the start; the draft is untouched.
        ctl.move_composer_up();
        assert_eq!(ctl.footer.composer.content(), "draft text");
        assert_eq!(ctl.footer.composer.cursor(), 0);
        // Second press browses, replacing the whole buffer.
        ctl.move_composer_up();
        assert_eq!(ctl.footer.composer.content(), "newer prompt");
        assert!(ctl.footer.composer.browsing());
        // While browsing, Up keeps walking older entries directly.
        ctl.move_composer_up();
        assert_eq!(ctl.footer.composer.content(), "older prompt");
        // Down walks back and finally restores the stashed draft.
        ctl.move_composer_down();
        assert_eq!(ctl.footer.composer.content(), "newer prompt");
        ctl.move_composer_down();
        assert_eq!(ctl.footer.composer.content(), "draft text");
        assert!(!ctl.footer.composer.browsing());
    }

    #[tokio::test]
    pub(crate) async fn single_row_down_ends_before_leaving_draft() {
        let mut ctl = empty_controller().await;
        ctl.footer.composer.set_text("draft");
        ctl.footer.composer.home();
        // Not browsing with the cursor mid-buffer: Down only jumps to
        // the end, it must not touch the draft or history state.
        ctl.move_composer_down();
        assert_eq!(ctl.footer.composer.content(), "draft");
        assert_eq!(ctl.footer.composer.cursor(), "draft".len());
    }

    #[tokio::test]
    pub(crate) async fn empty_buffer_up_browses_history_immediately() {
        let mut ctl = empty_controller().await;
        ctl.footer
            .composer
            .set_history_file(std::env::temp_dir().join("wf-keys-test-empty-history.txt"));
        ctl.footer.composer.clear_history();
        ctl.footer.composer.seed_older(vec!["only prompt".into()]);
        ctl.move_composer_up();
        assert_eq!(ctl.footer.composer.content(), "only prompt");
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
    pub(crate) async fn esc_while_processing_cancels_the_turn() {
        let mut ctl = empty_controller().await;
        ctl.footer.state.phase = Phase::Streaming;
        // A single Esc cancels the running turn locally; it never
        // borrows the exit channel or closes the tab.
        let generation_before = ctl.generation;
        assert!(matches!(
            ctl.handle_empty_esc(),
            InteractiveAction::Continue
        ));
        assert!(!ctl.is_processing(), "turn settled locally");
        assert_ne!(ctl.generation, generation_before);
        assert!(ctl.blockers.is_empty());
    }

    #[tokio::test]
    pub(crate) async fn ctrl_q_requests_app_quit_from_chat() {
        let mut ctl = empty_controller().await;
        assert!(matches!(
            ctl.handle_key(Key::ctrl(CKey::Char('q'))),
            InteractiveAction::QuitApp
        ));
    }

    #[tokio::test]
    pub(crate) async fn ctrl_c_while_processing_cancels_instead_of_exiting() {
        let mut ctl = empty_controller().await;
        ctl.footer.state.phase = Phase::Streaming;
        assert!(matches!(
            ctl.handle_key(Key::ctrl(CKey::Char('c'))),
            InteractiveAction::Continue
        ));
        assert!(!ctl.is_processing());
    }
}
