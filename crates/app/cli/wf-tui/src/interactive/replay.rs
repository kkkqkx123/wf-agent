//! Replay-history loading and pagination for the interactive session.

use crate::interactive::{InteractiveController, InteractiveEvent};
use crate::transcript::{HistoryLine, Role};

impl InteractiveController {
    /// Load persisted scrollback for an existing execution/session.
    ///
    /// Runs the (potentially large) history fetch on a background task so the
    /// event loop never blocks: a `LoadingBeginning` placeholder shows
    /// immediately and is replaced by the paged result (`ReplayLoaded`) when
    /// it lands. The tail page (newest records) is fetched first; when older
    /// records remain the state machine stays `Partial` so scrolling up past
    /// the top can page them in (`request_earlier_page`).
    pub fn load_replay(&mut self, session_id: &str) {
        // Reusing this tab for another session: stop any running turn
        // and its watcher, drop open blockers and remembered decisions,
        // then bump the generation so every in-flight result for the
        // previous context lands stale and is discarded.
        self.abort_turn();
        self.blockers.clear();
        self.remembered = crate::approval_overlay::ApprovalRemembered::default();
        self.sync_blocker_view();
        self.reset_turn_ownership();
        let generation = self.bump_generation();
        self.pager.begin();
        self.scrollback.clear();
        // Tool blocks belong to the previous session's scrollback; a
        // replay must never copy from stale registrations.
        self.tool_blocks.clear();
        self.tool_order.clear();
        self.execution_id = session_id.to_string();
        self.view_scroll = 0;
        self.tail_lag = 0;
        self.scroll_at_top = false;
        self.scrollback.push(HistoryLine::new_role(
            format!("▦ Loading history for {session_id}…"),
            Role::Muted,
        ));
        let version = self.bump_version();
        let width = self.last_layout_width;
        let scrollback = std::mem::take(&mut self.scrollback);
        self.prep.sync_replace(&scrollback, width, version);
        self.scrollback = scrollback;
        self.footer.state.execution_id = Some(session_id.to_string());
        // A replay repoints the session at another execution: drop stale
        // nested remotes and rebuild targets for the new execution. Local
        // drafts in the prompt queue are kept.
        self.nested_execution_id = None;
        self.nested_selected = None;
        self.nested_targets.clear();
        self.refresh_nested_targets();

        let client = self.client.clone();
        let session_id = session_id.to_string();
        let tx = self.tx.clone();
        let rules = self.markdown_rules_snapshot();
        tokio::spawn(async move {
            let conversation = crate::replay::conversation_records(&client, &session_id).await;
            let (lines, tool_blocks, has_more, next_before, failed) =
                match crate::replay::replay_scrollack_page_with_rules(
                    &client,
                    &session_id,
                    None,
                    crate::replay::REPLAY_PAGE_LIMIT,
                    &rules,
                )
                .await
                {
                    Ok(page) => (
                        page.lines,
                        page.tool_blocks,
                        page.has_more,
                        page.next_before,
                        false,
                    ),
                    Err(err) => (
                        vec![HistoryLine::new_role(
                            format!("✗ replay failed: {err}"),
                            Role::Error,
                        )],
                        Vec::new(),
                        false,
                        None,
                        true,
                    ),
                };
            let _ = tx.send(InteractiveEvent::ReplayLoaded {
                generation,
                session_id: session_id.clone(),
                lines,
                tool_blocks,
                conversation,
                has_more,
                next_before,
                failed,
            });
        });
    }

    /// Request the replay page that precedes the loaded history (older
    /// records), when the pager allows it. Runs on a background task; the
    /// result arrives as `InteractiveEvent::ReplayEarlier` and is prepended.
    pub fn request_earlier_page(&mut self) {
        if !self.pager.can_load_earlier() {
            return;
        }
        let before = self.pager.cursor.expect("Partial pager holds a cursor");
        self.pager.start_earlier();

        let client = self.client.clone();
        let session_id = self.footer.state.execution_id.clone().unwrap_or_default();
        let tx = self.tx.clone();
        let generation = self.generation;
        let rules = self.markdown_rules_snapshot();
        tokio::spawn(async move {
            let (lines, tool_blocks, has_more, next_before, failed) =
                match crate::replay::replay_scrollack_page_with_rules(
                    &client,
                    &session_id,
                    Some(before),
                    crate::replay::REPLAY_PAGE_LIMIT,
                    &rules,
                )
                .await
                {
                    Ok(page) => (
                        page.lines,
                        page.tool_blocks,
                        page.has_more,
                        page.next_before,
                        false,
                    ),
                    Err(err) => (
                        vec![HistoryLine::new_role(
                            format!("✗ earlier history failed: {err}"),
                            Role::Error,
                        )],
                        Vec::new(),
                        false,
                        None,
                        true,
                    ),
                };
            let _ = tx.send(InteractiveEvent::ReplayEarlier {
                generation,
                session_id,
                lines,
                tool_blocks,
                has_more,
                next_before,
                failed,
            });
        });
    }
}
