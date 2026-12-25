use super::*;
use tui_core::panel_select::Motion;

async fn started_controller() -> InteractiveController {
    let client = wf_client::WfClient::new(wf_client::ClientConfig::new("http://127.0.0.1:1"));
    InteractiveController::start(client, "exec".into()).await
}

async fn seeded_controller(width: u16, height: u16, lines: &[&str]) -> InteractiveController {
    let mut ctl = started_controller().await;
    ctl.last_layout_width = width;
    ctl.last_layout_height = height;
    ctl.last_scroll_area = Some(ratatui::layout::Rect::new(0, 0, width, height));
    for line in lines {
        ctl.pending_scroll.push(HistoryLine::new(*line));
    }
    ctl.settle_scrollback();
    ctl.tail_lag = 0;
    ctl.view_scroll = 0;
    ctl.sync_transcript_layout();
    ctl
}

fn selection_at(
    ctl: &InteractiveController,
    start: (usize, usize),
    end: (usize, usize),
) -> TranscriptSelection {
    let anchor = ctl
        .transcript_pos_at_display_row(start.0, start.1)
        .expect("anchor row is inside the viewport");
    let head = ctl
        .transcript_pos_at_display_row(end.0, end.1)
        .expect("head row is inside the viewport");
    TranscriptSelection { anchor, head }
}

#[tokio::test]
async fn scrolled_selection_keeps_the_same_characters() {
    let mut ctl = seeded_controller(20, 3, &["line0", "line1", "line2", "line3", "line4"]).await;
    let selection = selection_at(&ctl, (0, 0), (0, 5));
    assert_eq!(
        ctl.selected_transcript_text(selection),
        Some("line2".into())
    );
    ctl.view_scroll = 2;
    assert_eq!(
        ctl.selected_transcript_text(selection),
        Some("line2".into())
    );
    let moved = ctl
        .transcript_pos_at_display_row(2, 0)
        .expect("the same row is visible after scrolling");
    assert_eq!(moved, selection.anchor);
}

#[tokio::test]
async fn resized_selection_keeps_the_same_characters() {
    let mut ctl = seeded_controller(5, 3, &["abcdefghij"]).await;
    let selection = selection_at(&ctl, (0, 1), (1, 2));
    assert_eq!(
        ctl.selected_transcript_text(selection),
        Some("bcdefgh".into())
    );
    ctl.last_layout_width = 10;
    assert_eq!(
        ctl.selected_transcript_text(selection),
        Some("bcdefgh".into())
    );
    let moved = ctl
        .transcript_pos_at_display_row(0, 7)
        .expect("the logical position maps to one row at the wider width");
    assert_eq!(moved, selection.head);
}

#[tokio::test]
async fn autoscroll_moves_the_head_without_drifting_the_anchor() {
    let mut ctl = seeded_controller(
        20,
        3,
        &[
            "row0", "row1", "row2", "row3", "row4", "row5", "row6", "row7",
        ],
    )
    .await;
    let selection = selection_at(&ctl, (0, 0), (2, 3));
    ctl.set_transcript_selection(selection);
    ctl.start_transcript_autoscroll(1);
    assert!(ctl.tick_transcript_autoscroll());
    let after = ctl
        .transcript_selection()
        .expect("autoscroll keeps the selection alive");
    assert_eq!(after.anchor, selection.anchor);
    assert_ne!(after.head, selection.head);
    assert_eq!(
        ctl.selected_transcript_text(after),
        Some("row5\nrow6\nrow7".into())
    );
}

#[tokio::test]
async fn streaming_tail_stays_out_of_the_selection() {
    let mut ctl = seeded_controller(20, 4, &["committed"]).await;
    ctl.streaming = Some(HistoryLine::new("unfinished"));
    ctl.sync_transcript_layout();
    assert!(ctl.select_all_transcript());
    let selection = ctl.transcript_selection().expect("selection exists");
    assert_eq!(
        ctl.selected_transcript_text(selection),
        Some("committed".into())
    );
}

#[tokio::test]
async fn keyboard_selection_works_without_mouse_capture() {
    let mut ctl = seeded_controller(20, 3, &["alpha", "beta", "gamma"]).await;
    assert!(ctl.transcript_selection_keys_active());
    assert!(ctl.extend_transcript_selection(Motion::Up));
    let selection = ctl
        .transcript_selection()
        .expect("keyboard selection starts");
    assert_eq!(
        ctl.selected_transcript_text(selection),
        Some("beta\ng".into())
    );
    assert!(ctl.extend_transcript_selection(Motion::Up));
    let grown = ctl.transcript_selection().expect("selection stays");
    assert_eq!(
        ctl.selected_transcript_text(grown),
        Some("alpha\nbeta\ng".into())
    );
}

#[tokio::test]
async fn markdown_selection_uses_the_rendered_projection() {
    let mut ctl = started_controller().await;
    ctl.last_layout_width = 40;
    ctl.last_layout_height = 4;
    ctl.last_scroll_area = Some(ratatui::layout::Rect::new(0, 0, 40, 4));
    ctl.pending_scroll
        .push(HistoryLine::markdown("**bold** text"));
    ctl.settle_scrollback();
    ctl.tail_lag = 0;
    ctl.view_scroll = 0;
    ctl.sync_transcript_layout();
    assert!(ctl.select_all_transcript());
    let selection = ctl.transcript_selection().expect("selection exists");
    assert_eq!(
        ctl.selected_transcript_text(selection),
        Some("bold text".into())
    );
}

#[tokio::test]
async fn selection_seams_and_actor_marks_follow_entry_kinds() {
    use crate::transcript::{EntryKind, Role};
    let mut ctl = started_controller().await;
    ctl.last_layout_width = 40;
    ctl.last_layout_height = 8;
    ctl.last_scroll_area = Some(ratatui::layout::Rect::new(0, 0, 40, 8));
    ctl.pending_scroll
        .push(HistoryLine::new_role("❯ ask me", Role::Accent).with_kind(EntryKind::User));
    ctl.pending_scroll
        .push(HistoryLine::new_role("💭 think ", Role::Muted).with_kind(EntryKind::Reasoning));
    ctl.pending_scroll
        .push(HistoryLine::new_role("💭more", Role::Muted).with_kind(EntryKind::Reasoning));
    ctl.pending_scroll.push(HistoryLine::markdown("para one"));
    ctl.pending_scroll.push(HistoryLine::markdown("para two"));
    ctl.settle_scrollback();
    ctl.tail_lag = 0;
    ctl.view_scroll = 0;
    ctl.sync_transcript_layout();
    assert!(ctl.select_all_transcript());
    let selection = ctl.transcript_selection().expect("selection exists");
    assert_eq!(
        ctl.selected_transcript_text(selection),
        Some("ask me\nthink more\npara one\n\npara two".into())
    );
}

#[tokio::test]
async fn additive_regions_copy_together() {
    let mut ctl = seeded_controller(20, 4, &["alpha", "beta", "gamma", "delta"]).await;
    let first = selection_at(&ctl, (0, 0), (0, 5));
    ctl.set_transcript_selection(first);
    ctl.begin_additive_transcript_selection();
    let second = selection_at(&ctl, (2, 0), (2, 5));
    ctl.set_transcript_selection(second);
    assert_eq!(
        ctl.selected_transcript_text_all(None),
        Some("alpha\ngamma".into())
    );
    assert!(ctl.copy_transcript_selection());
    assert!(ctl.take_pending_copy().is_some());
    assert!(ctl.has_transcript_selection());
}

#[tokio::test]
async fn tail_catchup_slides_large_appends_in_bounded_steps() {
    let mut ctl = started_controller().await;
    ctl.simplified_render = false;
    ctl.tail_lag = 10;
    let first = ctl.advance_tail_catchup(10);
    assert_eq!(first, 7, "one frame advances at most three rows");
    assert_eq!(ctl.tail_lag, 7);
    // Fixed append sequence follows the curve without overshooting.
    let mut offsets = vec![first];
    while ctl.tail_lag > 0 {
        offsets.push(ctl.advance_tail_catchup(10));
    }
    assert_eq!(*offsets.last().unwrap_or(&1), 0);
    assert!(offsets.len() > 2, "large lags must span frames");
    for pair in offsets.windows(2) {
        assert!(pair[0] - pair[1] <= crate::tail::TAIL_CATCHUP_MAX_STEP);
    }
}

#[tokio::test]
async fn explicit_navigation_snaps_tail_instantly() {
    let mut ctl = started_controller().await;
    ctl.simplified_render = false;
    ctl.tail_lag = 9;
    ctl.jump_to_latest();
    assert_eq!(ctl.tail_lag, 0);
    assert_eq!(ctl.advance_tail_catchup(10), 0);
}

#[tokio::test]
async fn static_rendering_snaps_catchup_instantly() {
    let mut ctl = started_controller().await;
    ctl.simplified_render = true;
    ctl.tail_lag = 9;
    assert_eq!(ctl.advance_tail_catchup(10), 0);
}

#[tokio::test]
async fn manual_scroll_abandons_catchup_softly() {
    let mut ctl = started_controller().await;
    ctl.tail_lag = 6;
    ctl.scroll_history_up();
    assert_eq!(ctl.tail_lag, 0);
    assert!(ctl.view_scroll > 0);
}

fn approval_view(tool_name: &str) -> crate::approval_overlay::ApprovalView {
    crate::approval_overlay::ApprovalView::new(
        wf_types::interaction::tool_approval::ToolApprovalRequestData {
            tool_call_id: "call-1".to_string(),
            tool_name: tool_name.to_string(),
            tool_description: None,
            parameters: serde_json::Value::Null,
            risk_level: None,
            resolved_domains: None,
            pending_queue: None,
            batch_id: None,
            tool_index: None,
            total_tools: None,
            execution_id: None,
            taint_sources: Vec::new(),
        },
    )
}

fn question_view() -> crate::question_overlay::QuestionView {
    crate::question_overlay::QuestionView::from_request(
        "q-1",
        &serde_json::json!({ "prompt": "Pick a target\nsecond line" }),
    )
}

fn prompt_update_view() -> crate::prompt_update_overlay::PromptUpdateView {
    crate::prompt_update_overlay::PromptUpdateView::from_request(
        "pu-1",
        &serde_json::json!({
            "prompt": "System prompt changed. Apply?",
            "update_kind": "replacement",
            "active_text": "keep\nold\n",
            "candidate_text": "keep\nnew\n",
        }),
    )
}

#[tokio::test]
async fn prompt_update_apply_key_finishes_and_clears_view() {
    let mut ctl = started_controller().await;
    ctl.footer.prompt_update = Some(prompt_update_view());
    ctl.footer.present(crate::footer::FooterView::PromptUpdate);
    assert_eq!(
        ctl.footer.keymap_context(),
        crate::keymap::KeymapContext::PromptUpdate
    );
    ctl.handle_key(crate::keymap::Key::plain(crate::keymap::CKey::Char('y')));
    assert!(ctl.footer.prompt_update.is_none());
    assert_eq!(ctl.footer.view, crate::footer::FooterView::Prompt);
}

#[tokio::test]
async fn prompt_update_defer_key_finishes_and_clears_view() {
    let mut ctl = started_controller().await;
    ctl.footer.prompt_update = Some(prompt_update_view());
    ctl.footer.present(crate::footer::FooterView::PromptUpdate);
    ctl.handle_key(crate::keymap::Key::plain(crate::keymap::CKey::Char('n')));
    assert!(ctl.footer.prompt_update.is_none());
    assert_eq!(ctl.footer.view, crate::footer::FooterView::Prompt);
}

#[tokio::test]
async fn prompt_update_diff_key_queues_full_diff_viewer() {
    let mut ctl = started_controller().await;
    let view = prompt_update_view();
    let item = crate::interactive::BlockerItem::PromptUpdate {
        interaction_id: view.interaction_id().to_string(),
        execution_id: String::new(),
        state: crate::interactive::BlockerState::Pending,
        view,
        response: None,
    };
    assert!(ctl.enqueue_blocker(item));
    ctl.sync_blocker_view();
    ctl.handle_key(crate::keymap::Key::plain(crate::keymap::CKey::Char('d')));
    // Viewing the diff must not decide the update.
    assert_eq!(ctl.footer.view, crate::footer::FooterView::PromptUpdate);
    assert!(ctl.footer.prompt_update.is_some());
    let request = ctl.take_tool_viewer().expect("diff viewer request");
    assert!(request.is_diff);
    assert!(request.content.contains("-old"), "{}", request.content);
    assert!(request.content.contains("+new"), "{}", request.content);
}

#[tokio::test]
async fn wheel_targets_composer_only_on_the_input_row() {
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    let theme = crate::theme::Theme::dark_default();
    let mut ctl = started_controller().await;
    ctl.footer.composer.set_text("draft");
    let backend = TestBackend::new(40, 12);
    let mut terminal = Terminal::new(backend).expect("backend");
    terminal
        .draw(|frame| {
            ctl.draw(
                frame,
                frame.area(),
                &theme,
                crate::redraw::RedrawScope::Full,
            )
        })
        .expect("draw");
    let input = ctl.frame_layout.input_area;
    assert!(input.height >= 1 && input.width >= 2);
    // The input row feeds the composer editor...
    assert!(ctl.wheel_targets_composer(input.x + 1, input.y));
    // ...every other row belongs to the transcript, whatever the draft.
    assert!(!ctl.wheel_targets_composer(input.x + 1, 0));
    // With a blocker queued the footer is the blocker's: the wheel
    // scrolls the transcript and never routes into the composer.
    let view = prompt_update_view();
    let item = crate::interactive::BlockerItem::PromptUpdate {
        interaction_id: view.interaction_id().to_string(),
        execution_id: String::new(),
        state: crate::interactive::BlockerState::Pending,
        view,
        response: None,
    };
    assert!(ctl.enqueue_blocker(item));
    assert!(!ctl.wheel_targets_composer(input.x + 1, input.y));
}

#[tokio::test]
async fn prompt_update_blocker_reports_question_status() {
    use tui_terminal::terminal::state::ProgramStatusKind;
    let mut ctl = started_controller().await;
    ctl.footer.prompt_update = Some(prompt_update_view());
    ctl.note_blocker_opened(ProgramStatusKind::Question);
    let status = ctl.terminal_program_status(None);
    assert_eq!(status.kind, Some(ProgramStatusKind::Question));
    assert_eq!(
        status.message.as_deref(),
        Some("System prompt changed. Apply?")
    );
    assert!(!ctl.footer.prompt_update.is_none());
}

#[tokio::test]
async fn blocker_reports_the_most_recently_opened_dialog() {
    use tui_terminal::terminal::state::ProgramStatusKind;
    let mut ctl = started_controller().await;
    ctl.footer.approval = Some(approval_view("shell"));
    ctl.note_blocker_opened(ProgramStatusKind::Permission);
    ctl.footer.question = Some(question_view());
    ctl.note_blocker_opened(ProgramStatusKind::Question);
    let status = ctl.terminal_program_status(None);
    assert_eq!(status.kind, Some(ProgramStatusKind::Question));
    assert_eq!(status.message.as_deref(), Some("Pick a target"));
}

#[tokio::test]
async fn blocker_falls_back_when_the_top_dialog_closes() {
    use tui_terminal::terminal::state::ProgramStatusKind;
    let mut ctl = started_controller().await;
    ctl.footer.approval = Some(approval_view("shell"));
    ctl.note_blocker_opened(ProgramStatusKind::Permission);
    ctl.footer.question = Some(question_view());
    ctl.note_blocker_opened(ProgramStatusKind::Question);
    ctl.footer.question = None;
    let status = ctl.terminal_program_status(None);
    assert_eq!(status.kind, Some(ProgramStatusKind::Permission));
    assert_eq!(status.message.as_deref(), Some("shell"));
}

#[tokio::test]
async fn blocker_reopen_replaces_instead_of_stacking() {
    use tui_terminal::terminal::state::ProgramStatusKind;
    let mut ctl = started_controller().await;
    ctl.footer.approval = Some(approval_view("shell"));
    ctl.note_blocker_opened(ProgramStatusKind::Permission);
    ctl.footer.question = Some(question_view());
    ctl.note_blocker_opened(ProgramStatusKind::Question);
    ctl.note_blocker_opened(ProgramStatusKind::Permission);
    let status = ctl.terminal_program_status(None);
    assert_eq!(status.kind, Some(ProgramStatusKind::Permission));
    ctl.footer.approval = None;
    ctl.footer.question = None;
    let idle = ctl.terminal_program_status(None);
    assert_eq!(
        idle.state,
        tui_terminal::terminal::state::ProgramStatusState::Idle
    );
}

// ── graceful-exit error suppression ─────────────────────────────────

#[test]
fn terminal_events_render_normally_when_active() {
    let failed = ExecutionStreamEvent::Failed {
        error: "boom".into(),
    };
    let interrupted = ExecutionStreamEvent::Interrupted {
        reason: "user".into(),
    };
    assert!(InteractiveController::should_render_terminal(
        false, &failed
    ));
    assert!(InteractiveController::should_render_terminal(
        false,
        &interrupted
    ));
}

#[tokio::test]
async fn plugin_dialog_owns_focus_and_fails_closed_on_timeout() {
    use crate::question_overlay::QuestionOutcome;
    let mut ctl = started_controller().await;
    let confirm = tui_core::dialog::DialogRequest::Confirm {
        title: "rm?".to_string(),
        message: "delete?".to_string(),
        danger: true,
    };
    ctl.open_plugin_dialog("review.bot", confirm, 1000, 5)
        .expect("opens");
    assert!(ctl.plugin_dialog_active());
    assert!(ctl.footer.question.is_some());
    // A second dialog for another plugin queues behind the first
    // instead of being rejected; the same plugin cannot re-open.
    ctl.open_plugin_dialog(
        "other",
        tui_core::dialog::DialogRequest::Input {
            title: "x".to_string(),
            message: "y".to_string(),
            placeholder: None,
            secret: false,
        },
        1000,
        5,
    )
    .expect("second dialog queues");
    assert!(ctl
        .open_plugin_dialog(
            "other",
            tui_core::dialog::DialogRequest::Confirm {
                title: "dup".to_string(),
                message: "dup".to_string(),
                danger: false,
            },
            1000,
            5,
        )
        .is_err());
    let outcome = ctl.answer_plugin_dialog(QuestionOutcome::Selected(vec![0]));
    assert_eq!(
        outcome,
        Some(tui_core::dialog::DialogOutcome::Confirmed(true))
    );
    // The second dialog is now the head, still active.
    assert!(ctl.plugin_dialog_active());
    assert!(ctl.close_plugin_dialog());
    assert!(!ctl.plugin_dialog_active());
    let select = tui_core::dialog::DialogRequest::Select {
        title: "pick".to_string(),
        message: "one".to_string(),
        options: vec!["a".to_string(), "b".to_string()],
    };
    ctl.open_plugin_dialog("review.bot", select, 1000, 1)
        .expect("opens");
    let timed_out = ctl.cancel_expired_plugin_dialog(1000 + 1001);
    assert_eq!(
        timed_out,
        Some(tui_core::dialog::DialogOutcome::Selected(None))
    );
    assert!(!ctl.plugin_dialog_active());
}

#[test]
fn terminal_failures_are_suppressed_after_graceful_exit() {
    // A `Failed`/`Interrupted` event that arrives while the session is
    // exiting must not land on screen (or be treated as a failure the UI
    // needs to reflect); the graceful flag routes it into the quiet drain.
    let failed = ExecutionStreamEvent::Failed {
        error: "runtime closed".into(),
    };
    let interrupted = ExecutionStreamEvent::Interrupted {
        reason: "shutdown".into(),
    };
    assert!(!InteractiveController::should_render_terminal(
        true, &failed
    ));
    assert!(!InteractiveController::should_render_terminal(
        true,
        &interrupted
    ));
    // Non-terminal events are unaffected by the flag.
    let llm = ExecutionStreamEvent::LlmDelta {
        content: "ok".into(),
    };
    assert!(InteractiveController::should_render_terminal(true, &llm));
}

fn allow_copy(ctl: &mut InteractiveController) {
    ctl.apply_copy_policy(tui_core::copy::CopyPolicy {
        default_target: tui_core::copy::CopyDefaultTarget::Message,
        allowed: true,
        deny: None,
    });
}

#[tokio::test]
async fn copy_payloads_read_source_segments() {
    use crate::interactive::copy::CopyPayload;
    use crate::transcript::{EntryKind, Role};
    let mut ctl = started_controller().await;
    ctl.last_layout_width = 40;
    ctl.last_layout_height = 8;
    ctl.last_scroll_area = Some(ratatui::layout::Rect::new(0, 0, 40, 8));
    ctl.pending_scroll
        .push(HistoryLine::new_role("❯ first question", Role::Accent).with_kind(EntryKind::User));
    ctl.pending_scroll
        .push(HistoryLine::new_role("💭 think ", Role::Muted).with_kind(EntryKind::Reasoning));
    ctl.pending_scroll
        .push(HistoryLine::new_role("💭more", Role::Muted).with_kind(EntryKind::Reasoning));
    ctl.pending_scroll
        .push(HistoryLine::markdown("intro\n```rust\nlet a = 1;\n```"));
    ctl.pending_scroll
        .push(HistoryLine::markdown("second message"));
    ctl.settle_scrollback();
    ctl.sync_transcript_layout();
    match ctl.copy_payload_at_index(0) {
        Some(CopyPayload::Ready { text, label }) => {
            assert_eq!(text, "first question");
            assert_eq!(label, "user prompt");
        }
        _ => panic!("user payload expected"),
    }
    match ctl.copy_payload_at_index(1) {
        Some(CopyPayload::Ready { text, label }) => {
            assert_eq!(text, "think more");
            assert_eq!(label, "reasoning");
        }
        _ => panic!("reasoning payload expected"),
    }
    match ctl.copy_payload_at_index(3) {
        Some(CopyPayload::Ready { text, label }) => {
            assert_eq!(text, "let a = 1;");
            assert_eq!(label, "code block");
        }
        _ => panic!("code payload expected"),
    }
    match ctl.copy_payload_at_index(4) {
        Some(CopyPayload::Ready { text, .. }) => {
            assert_eq!(text, "intro\n```rust\nlet a = 1;\n```\nsecond message");
        }
        _ => panic!("message payload expected"),
    }
    // Keyboard parity reaches the same segments by from-end counts.
    allow_copy(&mut ctl);
    ctl.request_copy_with_arg("message");
    assert_eq!(
        ctl.take_pending_copy().expect("message queued").text,
        "intro\n```rust\nlet a = 1;\n```\nsecond message"
    );
    ctl.request_copy_with_arg("user");
    assert_eq!(
        ctl.take_pending_copy().expect("user queued").text,
        "first question"
    );
    ctl.request_copy_with_arg("reasoning");
    assert_eq!(
        ctl.take_pending_copy().expect("reasoning queued").text,
        "think more"
    );
    ctl.request_copy_with_arg("code 1");
    assert_eq!(
        ctl.take_pending_copy().expect("code queued").text,
        "let a = 1;"
    );
    ctl.request_copy_with_arg("message 9");
    let notice = ctl.take_copy_notice().expect("range notice");
    assert!(notice.contains("out of range"), "{notice}");
}

#[tokio::test]
async fn copy_messages_count_by_turn_not_segment() {
    use crate::interactive::copy::CopyPayload;
    use crate::transcript::{EntryKind, Role};
    let mut ctl = started_controller().await;
    ctl.last_layout_width = 40;
    ctl.last_layout_height = 8;
    ctl.last_scroll_area = Some(ratatui::layout::Rect::new(0, 0, 40, 8));
    // Turn one: assistant text interrupted by a reasoning row and a
    // tool row still counts as one message (segments joined by \n).
    ctl.pending_scroll
        .push(HistoryLine::new_role("❯ first question", Role::Accent).with_kind(EntryKind::User));
    ctl.pending_scroll
        .push(HistoryLine::markdown("turn one part a"));
    ctl.pending_scroll.push(
        HistoryLine::new_role("💭 thinking between", Role::Muted).with_kind(EntryKind::Reasoning),
    );
    ctl.pending_scroll
        .push(HistoryLine::new_role("✓ bash", Role::Add).with_kind(EntryKind::ToolSummary));
    ctl.pending_scroll
        .push(HistoryLine::markdown("turn one part b"));
    // Turn two.
    ctl.pending_scroll
        .push(HistoryLine::new_role("❯ second question", Role::Accent).with_kind(EntryKind::User));
    ctl.pending_scroll
        .push(HistoryLine::markdown("turn two answer"));
    ctl.settle_scrollback();
    ctl.sync_transcript_layout();
    allow_copy(&mut ctl);
    ctl.request_copy_with_arg("message 2");
    assert_eq!(
        ctl.take_pending_copy().expect("turn one queued").text,
        "turn one part a\nturn one part b"
    );
    ctl.request_copy_with_arg("message 1");
    assert_eq!(
        ctl.take_pending_copy().expect("turn two queued").text,
        "turn two answer"
    );
    ctl.request_copy_with_arg("message 3");
    let notice = ctl.take_copy_notice().expect("range notice");
    assert!(notice.contains("1..=2"), "{notice}");
    // The glyph on either part of turn one resolves the same round text.
    for index in [1usize, 4usize] {
        match ctl.copy_payload_at_index(index) {
            Some(CopyPayload::Ready { text, label }) => {
                assert_eq!(text, "turn one part a\nturn one part b", "index {index}");
                assert_eq!(label, "message");
            }
            _ => panic!("message payload expected at {index}"),
        }
    }
}

#[tokio::test]
async fn selection_text_carries_no_glyph_marker() {
    let mut ctl = seeded_controller(40, 4, &["abc", "def"]).await;
    ctl.hover_cell = Some((39, 0));
    assert!(ctl.select_all_transcript());
    let selection = ctl.transcript_selection().expect("selection exists");
    assert_eq!(
        ctl.selected_transcript_text(selection),
        Some("abc\ndef".into())
    );
}

fn tool_end(
    id: &str,
    name: &str,
    result: &str,
    spill: Option<(u32, usize)>,
) -> ExecutionStreamEvent {
    ExecutionStreamEvent::ToolEnd {
        tool_call_id: id.to_string(),
        tool_name: name.to_string(),
        success: true,
        result: result.to_string(),
        error: None,
        error_code: None,
        display: None,
        background: None,
        spill_ref: spill
            .map(|(iteration, index)| wf_types::tool::ToolSpillRef { iteration, index }),
    }
}

#[tokio::test]
async fn tool_blocks_record_spill_coordinates_and_fetch_lands() {
    let mut ctl = started_controller().await;
    allow_copy(&mut ctl);
    ctl.tool_config.block_max_bytes = 4;
    // Coordinates arrive only from the protocol field: t1/t2 carry
    // server-assigned refs, t3 (a gate-style call without an audit
    // record) carries none even though it streams in the same order.
    ctl.handle_turn_event(tool_end("t1", "bash", "0123456789", Some((3, 0))));
    ctl.handle_turn_event(tool_end("t2", "bash", "abcdefghij", Some((3, 1))));
    ctl.tool_config.block_max_bytes = 64;
    ctl.handle_turn_event(tool_end("t3", "bash", "short", None));
    assert_eq!(
        ctl.tool_blocks.get("t1").and_then(|b| b.spill_ref()),
        Some((3, 0))
    );
    assert_eq!(
        ctl.tool_blocks.get("t2").and_then(|b| b.spill_ref()),
        Some((3, 1))
    );
    assert_eq!(ctl.tool_blocks.get("t3").and_then(|b| b.spill_ref()), None);
    // The coordinate-less tool copies its stored text immediately,
    // excerpt-labeled only when locally capped (it is not here).
    ctl.request_copy_with_arg("tool 1");
    assert_eq!(
        ctl.take_pending_copy().expect("excerpt queued").text,
        "short"
    );
    // A coordinated tool arms a server fetch instead of queueing.
    ctl.request_copy_with_arg("tool 3");
    assert!(ctl.take_pending_copy().is_none());
    let (ticket, pending_id, _) = ctl.pending_tool_spill.clone().expect("fetch armed");
    assert_eq!(pending_id, "t1");
    // The fetched full text contains the capped excerpt core ("6789").
    ctl.apply_tool_spill_ready(ticket, Ok(Some("0123456789".to_string())));
    assert_eq!(
        ctl.take_pending_copy().expect("full queued").text,
        "0123456789"
    );
    assert_eq!(
        ctl.tool_blocks
            .get("t1")
            .and_then(|b| b.cached_full_output()),
        Some("0123456789")
    );
    // A fetch landing foreign text degrades to the excerpt with an
    // explicit coordinate-mismatch label and caches nothing.
    ctl.request_copy_with_arg("tool 2");
    let (ticket, pending_id, _) = ctl.pending_tool_spill.clone().expect("fetch armed");
    assert_eq!(pending_id, "t2");
    ctl.apply_tool_spill_ready(ticket, Ok(Some("unrelated output".to_string())));
    let queued = ctl.take_pending_copy().expect("excerpt queued");
    assert!(queued.text.contains("ghij"), "{}", queued.text);
    assert!(
        queued.label.contains("coordinate mismatch"),
        "{}",
        queued.label
    );
    assert_eq!(
        ctl.tool_blocks
            .get("t2")
            .and_then(|b| b.cached_full_output()),
        None
    );
    // A gone spill falls back to the excerpt with an explicit label.
    ctl.request_copy_with_arg("tool 2");
    let (ticket, pending_id, _) = ctl.pending_tool_spill.clone().expect("fetch armed");
    ctl.apply_tool_spill_ready(ticket, Ok(None));
    let queued = ctl.take_pending_copy().expect("excerpt queued");
    assert!(
        queued.label.contains("full output gone"),
        "{}",
        queued.label
    );
}

#[tokio::test]
async fn replay_registered_blocks_copy_as_excerpts() {
    use crate::interactive::copy::CopyTargetKind;
    use crate::replay::ReplayToolBlock;
    use crate::transcript::{EntryKind, Role};
    let mut ctl = started_controller().await;
    allow_copy(&mut ctl);
    ctl.pending_scroll.push(
        HistoryLine::new_role("✓ execute_command", Role::Add).with_kind(EntryKind::ToolSummary),
    );
    ctl.pending_scroll.push(
        HistoryLine::new_role("replayed body line", Role::Muted).with_kind(EntryKind::ToolBody),
    );
    ctl.settle_scrollback();
    ctl.register_replay_blocks(
        vec![ReplayToolBlock {
            tool_call_id: "call-r1".to_string(),
            tool_name: "execute_command".to_string(),
            success: true,
            output: "replayed body line".to_string(),
            spill_ref: None,
            line_index: 0,
            body_len: 1,
        }],
        true,
    );
    assert_eq!(ctl.copy_target_at_index(0), Some(CopyTargetKind::Tool));
    assert_eq!(ctl.copy_target_at_index(1), Some(CopyTargetKind::Tool));
    ctl.request_copy_with_arg("tool");
    let queued = ctl.take_pending_copy().expect("replay excerpt queued");
    assert_eq!(queued.text, "replayed body line");
    assert!(queued.label.contains("(excerpt)"), "{}", queued.label);
    // A fresh replay page replaces stale registrations wholesale.
    ctl.register_replay_blocks(Vec::new(), true);
    assert!(ctl.tool_blocks.is_empty());
    assert!(ctl.tool_order.is_empty());
}

#[tokio::test]
async fn question_from_a_foreign_execution_never_lands() {
    let mut ctl = started_controller().await;
    let generation = ctl.bump_generation();
    ctl.register_turn_execution("loop-1");
    ctl.tx
        .send(InteractiveEvent::QuestionRequested {
            generation,
            execution_id: "loop-2".to_string(),
            interaction_id: "q-foreign".to_string(),
            request: serde_json::json!({"prompt": "foreign?", "options": ["Yes"]}),
        })
        .expect("send");
    ctl.handle_events();
    assert!(ctl.footer.question.is_none());
}

#[tokio::test]
async fn question_from_a_stale_generation_never_lands() {
    let mut ctl = started_controller().await;
    let stale = ctl.bump_generation();
    ctl.bump_generation();
    ctl.tx
        .send(InteractiveEvent::QuestionRequested {
            generation: stale,
            execution_id: String::new(),
            interaction_id: "q-stale".to_string(),
            request: serde_json::json!({"prompt": "stale?", "options": ["Yes"]}),
        })
        .expect("send");
    ctl.handle_events();
    assert!(ctl.footer.question.is_none());
}

#[tokio::test]
async fn question_from_the_owning_execution_lands() {
    let mut ctl = started_controller().await;
    let generation = ctl.bump_generation();
    ctl.register_turn_execution("loop-1");
    ctl.tx
        .send(InteractiveEvent::QuestionRequested {
            generation,
            execution_id: "loop-1".to_string(),
            interaction_id: "q-own".to_string(),
            request: serde_json::json!({"prompt": "own?", "options": ["Yes"]}),
        })
        .expect("send");
    ctl.handle_events();
    assert!(ctl.footer.question.is_some());
}

fn send_question(ctl: &InteractiveController, generation: u64, id: &str) {
    ctl.tx
        .send(InteractiveEvent::QuestionRequested {
            generation,
            execution_id: String::new(),
            interaction_id: id.to_string(),
            request: serde_json::json!({"prompt": "pick", "options": ["a", "b"]}),
        })
        .expect("send question");
}

#[tokio::test]
async fn queued_questions_gate_in_arrival_order_with_dedup() {
    let mut ctl = started_controller().await;
    let generation = ctl.bump_generation();
    send_question(&ctl, generation, "q1");
    send_question(&ctl, generation, "q2");
    send_question(&ctl, generation, "q1");
    ctl.handle_events();
    assert_eq!(ctl.blockers.len(), 2, "redelivery is deduplicated");
    assert_eq!(
        ctl.footer
            .question
            .as_ref()
            .map(|view| view.interaction_id()),
        Some("q1")
    );
    // A failed answer keeps the head queued for retry.
    ctl.settle_blocker_answer("q1", false, Some("boom".to_string()));
    assert_eq!(
        ctl.footer
            .question
            .as_ref()
            .map(|view| view.interaction_id()),
        Some("q1")
    );
    assert_eq!(
        ctl.blockers.front().map(|item| item.state()),
        Some(crate::interactive::BlockerState::Failed)
    );
    // Success pops the head and presents the next question.
    ctl.settle_blocker_answer("q1", true, None);
    assert_eq!(
        ctl.footer
            .question
            .as_ref()
            .map(|view| view.interaction_id()),
        Some("q2")
    );
}

#[tokio::test]
async fn question_draft_typed_through_keys_submits_the_real_text() {
    let mut ctl = started_controller().await;
    let generation = ctl.bump_generation();
    send_question(&ctl, generation, "q1");
    ctl.handle_events();
    // Enter with no pick and a blank draft refuses; nothing submits.
    ctl.handle_key(crate::keymap::Key::plain(crate::keymap::CKey::Enter));
    assert_eq!(
        ctl.blockers.front().map(|item| item.state()),
        Some(crate::interactive::BlockerState::Pending)
    );
    for c in "because".chars() {
        ctl.handle_key(crate::keymap::Key::plain(crate::keymap::CKey::Char(c)));
    }
    let draft = match ctl.blockers.front() {
        Some(crate::interactive::BlockerItem::Question { view, .. }) => {
            view.draft_text().to_string()
        }
        other => panic!("expected question head, got {other:?}"),
    };
    assert_eq!(draft, "because");
    ctl.handle_key(crate::keymap::Key::plain(crate::keymap::CKey::Enter));
    let (state, response) = match ctl.blockers.front() {
        Some(crate::interactive::BlockerItem::Question {
            state, response, ..
        }) => (*state, response.clone()),
        other => panic!("expected question head, got {other:?}"),
    };
    assert_eq!(state, crate::interactive::BlockerState::Submitting);
    assert_eq!(response, Some(serde_json::json!("because")));
}
