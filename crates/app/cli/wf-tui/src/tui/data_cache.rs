//! Per-screen data cache plumbing for the TUI shell: TTL policy, background
//! fetch bookkeeping and the result channel folding.

use std::time::{Duration, Instant};

use crate::fetch::fetch_for;
use crate::overlay::Feedback;
use crate::screens::{ScreenData, ScreenKind};
use crate::state::{CachedScreen, DetailCache, DetailKey, ScreenRequestKey};

use super::TuiApp;

/// Fallback cache TTL for screens without a dedicated policy.
const DEFAULT_DATA_TTL: Duration = Duration::from_secs(5);
/// A fetch that never reports back is retried after this duration.
pub(super) const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Per-screen cache TTL: the live event feeds invalidate out of band, so
/// these are only a slow safety net for missed pushes.
pub(super) fn data_ttl(kind: ScreenKind) -> Duration {
    match kind {
        ScreenKind::Dashboard => Duration::from_secs(60),
        ScreenKind::Workflow => Duration::from_secs(30),
        ScreenKind::Executions | ScreenKind::Checkpoints => Duration::from_secs(30),
        ScreenKind::Insights => Duration::from_secs(60),
        ScreenKind::Catalog | ScreenKind::Git => Duration::from_secs(60),
        ScreenKind::FileWorkspace
        | ScreenKind::FileTimeline
        | ScreenKind::FileSync
        | ScreenKind::EditSessions
        | ScreenKind::FileApprovals
        | ScreenKind::Conflicts => Duration::from_secs(30),
        ScreenKind::Settings => DEFAULT_DATA_TTL,
        ScreenKind::Interactive => DEFAULT_DATA_TTL,
    }
}

/// Fresh detail lines stay cached this long; event invalidation drops the
/// screen rows, and this only bounds reselection refetches.
const DETAIL_TTL: Duration = Duration::from_secs(30);

/// Payload sent back by a background fetch.
pub(super) enum DataResult {
    /// One screen's cached model plus its server truncation flag,
    /// tagged with the full request key it answered. A key that no
    /// longer matches the in-flight slot is stale and dropped.
    Screen {
        key: ScreenRequestKey,
        result: Box<crate::error::CliResult<(ScreenData, bool)>>,
    },
    /// Search palette results for the submitted query.
    SearchPalette {
        query: String,
        result: crate::error::CliResult<(Vec<crate::screens::SearchRow>, usize, bool)>,
    },
    /// One page of the history overlay's scrollback, tagged with the session
    /// it belongs to and whether it is the page behind the loaded window.
    History {
        session_id: String,
        earlier: bool,
        result: crate::error::CliResult<crate::replay::ReplayPage>,
    },
    /// Rendered checkpoint detail text for the read-only viewer modal.
    CheckpointDetail {
        title: String,
        result: crate::error::CliResult<String>,
    },
    /// Rendered checkpoint chain text for the read-only viewer modal.
    CheckpointChain {
        title: String,
        result: crate::error::CliResult<String>,
    },
    /// Detail lines for the executions/workflow subview panes.
    Detail {
        key: DetailKey,
        title: String,
        result: crate::error::CliResult<Vec<String>>,
    },
    /// Assembled session tree nodes for the tree overlay, tagged with the
    /// session they belong to.
    SessionTree {
        session_id: String,
        result: crate::error::CliResult<crate::session_tree::AssembledTree>,
    },
    /// Conversation shape probe result for one session. Only tree hits
    /// are applied; linear sessions keep the controller default.
    TreeShape { session_id: String, tree: bool },
    /// A tree step job settled. The handler announces it and refreshes
    /// the browser when it still shows the same session.
    TreeStepSettled { session_id: String, summary: String },
    /// Recent sessions for the session list recent pane.
    RecentSessions {
        result: crate::error::CliResult<Vec<crate::session_list::RecentSession>>,
    },
    /// Fresh sidebar section data (files, git, mcp) for the session
    /// panel, tagged with the execution it was fetched for.
    Sidebar {
        execution_id: String,
        fetch: crate::fetch::SidebarFetch,
    },
}

impl TuiApp {
    /// Fetch `kind` unless fresh data is cached or a fetch is in flight.
    pub(crate) fn request_data(&mut self, kind: ScreenKind) {
        if !kind.has_data() {
            return;
        }
        let filter = self.app.screen.exec_filter;
        let execution_id = self
            .sessions
            .active()
            .and_then(|session| session.session_id())
            .map(str::to_owned);
        let file_timeline_path = self.app.screen.file_timeline_path.clone();
        let key = ScreenRequestKey {
            kind,
            filter,
            execution_id: execution_id.clone(),
            file_timeline_path: file_timeline_path.clone(),
            epoch: self.app.screen.epoch(kind),
        };
        if self.app.screen.is_fresh(kind, data_ttl(kind), &key) {
            return;
        }
        if self.app.screen.has_inflight(kind, FETCH_TIMEOUT, &key) {
            return;
        }
        // A different key replaces the slot: the older fetch may still
        // land, but its key will no longer match and it is dropped.
        self.app
            .screen
            .inflight
            .insert(kind, (key.clone(), Instant::now()));
        let client = self.client.clone();
        let tx = self.data_tx.clone();
        let handle = tokio::spawn(async move {
            let result = fetch_for(
                &client,
                kind,
                filter,
                execution_id.as_deref(),
                file_timeline_path.as_deref(),
            )
            .await;
            let _ = tx.send(DataResult::Screen {
                key,
                result: Box::new(result),
            });
        });
        self.tasks.push(handle);
    }

    /// Request the sidebar's fetched sections (files, git, mcp) unless the
    /// panel is hidden, a fetch is in flight, or the cache is still fresh. A
    /// session switch bypasses the interval so the file history never lags one
    /// session behind, clearing the stale rows while the new fetch runs.
    pub(crate) fn request_sidebar_data(&mut self) {
        if !self.sidebar {
            return;
        }
        let Some(execution_id) = self
            .sessions
            .active()
            .and_then(|session| session.session_id())
            .map(str::to_owned)
        else {
            return;
        };
        if self.sidebar_fetch_session.as_deref() != Some(execution_id.as_str()) {
            self.sidebar_fetch_session = Some(execution_id.clone());
            self.sidebar_fetch.files = None;
        } else if self.sidebar_fetched_at.is_some_and(|at| {
            at.elapsed() < Duration::from_millis(self.perf_policy.sidebar_refresh_interval_ms)
        }) {
            return;
        }
        if self.sidebar_inflight_execution.as_deref() == Some(execution_id.as_str()) {
            return;
        }
        // A session switch replaces any in-flight fetch: the stale
        // result is dropped by execution id when it lands.
        self.sidebar_inflight_execution = Some(execution_id.clone());
        let client = self.client.clone();
        let tx = self.data_tx.clone();
        let handle = tokio::spawn(async move {
            let fetch = crate::fetch::fetch_sidebar(&client, Some(execution_id.clone())).await;
            let _ = tx.send(DataResult::Sidebar {
                execution_id,
                fetch,
            });
        });
        self.tasks.push(handle);
    }

    /// Fold a fetched sidebar payload into the cache, keeping the previous
    /// rows for any section the fetch could not reach.
    pub(crate) fn merge_sidebar_fetch(&mut self, fetch: crate::fetch::SidebarFetch) {
        if fetch.git.is_some() {
            self.sidebar_fetch.git = fetch.git;
        }
        if fetch.files.is_some() {
            self.sidebar_fetch.files = fetch.files;
        }
        if fetch.mcp.is_some() {
            self.sidebar_fetch.mcp = fetch.mcp;
        }
    }

    /// Fetch search hits for the palette's submitted query.
    pub(crate) fn request_search_palette(&mut self, query: String) {
        let client = self.client.clone();
        let tx = self.data_tx.clone();
        let handle = tokio::spawn(async move {
            let result = crate::fetch::fetch_search_rows(&client, &query).await;
            let _ = tx.send(DataResult::SearchPalette { query, result });
        });
        self.tasks.push(handle);
    }

    /// Drop cached data for `kind` so the next request refetches, including
    /// the interactive panels whose candidate rows mirror that screen.
    pub(crate) fn invalidate(&mut self, kind: ScreenKind) {
        self.app.screen.invalidate(kind);
        for tab in self.sessions.iter_mut() {
            tab.controller.invalidate_panel_caches(kind);
        }
    }

    /// Detail key plus viewer title for the current selection when the
    /// active executions/workflow subview needs fetched lines. Overview and
    /// summary render from the cached row and yield no key.
    pub(crate) fn current_detail_key(&self) -> Option<(DetailKey, String)> {
        match self.app.screen.navigation.current_kind() {
            ScreenKind::Executions => {
                let view = self.app.screen.exec_view;
                if view == crate::screens::ExecView::Overview {
                    return None;
                }
                let rows = match self.app.screen.display_data() {
                    ScreenData::Executions(rows) => rows,
                    _ => return None,
                };
                let selected = self.app.screen.navigation.selected();
                rows.get(selected.min(rows.len().saturating_sub(1)))
                    .map(|row| {
                        (
                            DetailKey {
                                kind: ScreenKind::Executions,
                                id: row.id.clone(),
                                view: view.index(),
                            },
                            format!("{} {}", view.label(), crate::screens::short_id(&row.id)),
                        )
                    })
            }
            ScreenKind::Workflow => {
                let view = self.app.screen.workflow_view;
                if view == crate::screens::WorkflowView::Summary {
                    return None;
                }
                let rows = match self.app.screen.display_data() {
                    ScreenData::Workflow(rows) => rows,
                    _ => return None,
                };
                let selected = self.app.screen.navigation.selected();
                rows.get(selected.min(rows.len().saturating_sub(1)))
                    .map(|row| {
                        (
                            DetailKey {
                                kind: ScreenKind::Workflow,
                                id: row.id.clone(),
                                view: view.index(),
                            },
                            format!("{} {}", view.label(), row.name),
                        )
                    })
            }
            _ => None,
        }
    }

    /// Fetch detail lines for the current selection when the active
    /// executions/workflow subview needs them. Overview and summary render
    /// from the cached row and never fetch.
    pub(crate) fn request_detail_for_current(&mut self) {
        let Some((key, title)) = self.current_detail_key() else {
            return;
        };
        let (ScreenKind::Executions | ScreenKind::Workflow) = key.kind else {
            return;
        };
        if self
            .app
            .screen
            .detail_for(&key)
            .is_some_and(|cached| cached.at.elapsed() < DETAIL_TTL)
        {
            return;
        }
        if self
            .app
            .screen
            .detail_inflight
            .as_ref()
            .is_some_and(|(pending, at)| *pending == key && at.elapsed() < FETCH_TIMEOUT)
        {
            return;
        }
        self.app.screen.detail_scroll = 0;
        self.app
            .screen
            .detail_inflight
            .replace((key.clone(), Instant::now()));
        let client = self.client.clone();
        let tx = self.data_tx.clone();
        let (kind, id, view) = (key.kind, key.id.clone(), key.view);
        let handle = tokio::spawn(async move {
            let result = if kind == ScreenKind::Executions {
                crate::fetch::fetch_exec_detail(
                    &client,
                    &id,
                    crate::screens::ExecView::from_index(view),
                )
                .await
            } else {
                crate::fetch::fetch_workflow_detail(
                    &client,
                    &id,
                    crate::screens::WorkflowView::from_index(view),
                )
                .await
            };
            let _ = tx.send(DataResult::Detail { key, title, result });
        });
        self.tasks.push(handle);
    }

    /// Reset the settings scroll when fresh settings land so the view
    /// returns to the top instead of pointing past the new content.
    pub(crate) fn clamp_settings_scroll(&mut self) {
        self.app.screen.settings_scroll = 0;
    }

    /// Reap finished fetches and fold them into the cache. Returns whether the
    /// cache or a notice changed (so the caller can request a repaint).
    pub(crate) fn drain_data(&mut self) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.data_rx.try_recv() {
            match msg {
                DataResult::Screen { key, result } => {
                    let kind = key.kind;
                    // Accept only a result that still owns the in-flight
                    // slot: a newer request replaced it, or the screen was
                    // invalidated after this fetch started (which clears
                    // the slot and bumps the epoch), so this payload is
                    // stale and must not touch the cache.
                    let owns_slot = self
                        .app
                        .screen
                        .inflight
                        .get(&kind)
                        .is_some_and(|(pending, _)| *pending == key);
                    if !owns_slot {
                        continue;
                    }
                    self.app.screen.inflight.remove(&kind);
                    match *result {
                        Ok((data, has_more)) => {
                            self.app.screen.data_cache.insert(
                                kind,
                                CachedScreen {
                                    key,
                                    data,
                                    at: Instant::now(),
                                },
                            );
                            self.app.screen.truncated.insert(kind, has_more);
                            if kind == ScreenKind::Settings {
                                self.clamp_settings_scroll();
                            }
                            changed = true;
                        }
                        Err(err) => {
                            self.app.notice.set(format!("{}: {err}", kind.title()));
                            changed = true;
                        }
                    }
                }
                DataResult::SearchPalette { query, result } => {
                    match result {
                        Ok((rows, total, truncated)) => {
                            self.search_palette.land(&query, rows, total, truncated);
                        }
                        Err(err) => {
                            self.search_palette.fail(&query, format!("{err}"));
                        }
                    }
                    changed = true;
                }
                DataResult::History {
                    session_id,
                    earlier,
                    result,
                } => {
                    // A page for a session the overlay no longer shows belongs
                    // to a window that was closed or reopened meanwhile.
                    if self.history.session_id() != Some(session_id.as_str()) {
                        continue;
                    }
                    match result {
                        Ok(page) => self.history.land(page, earlier),
                        Err(err) => self.history.fail(format!("{err}")),
                    }
                    changed = true;
                }
                DataResult::SessionTree { session_id, result } => {
                    // Nodes for a session the overlay no longer shows belong
                    // to a window that was closed or reopened meanwhile.
                    if self.session_tree.session_id() != Some(session_id.as_str()) {
                        continue;
                    }
                    match result {
                        Ok(assembled) => self.session_tree.land(
                            assembled.nodes,
                            assembled.truncated,
                            assembled.total_messages,
                        ),
                        Err(err) => self.session_tree.fail(format!("{err}")),
                    }
                    changed = true;
                }
                DataResult::TreeShape { session_id, tree } => {
                    if tree {
                        let mut hit = false;
                        for tab in self.sessions.iter_mut() {
                            if tab.execution_id().is_some_and(|id| id == session_id) {
                                tab.controller.set_tree_mode(true);
                                hit = true;
                            }
                        }
                        if hit {
                            changed = true;
                        }
                    }
                }
                DataResult::TreeStepSettled {
                    session_id,
                    summary,
                } => {
                    self.app.notice.set(summary);
                    if self.session_tree.session_id() == Some(session_id.as_str()) {
                        self.request_session_tree();
                    }
                    changed = true;
                }
                DataResult::RecentSessions { result } => {
                    match result {
                        Ok(rows) => self.session_list.set_recent(rows),
                        Err(err) => self.app.notice.set(format!("recent sessions: {err}")),
                    }
                    if self.overlay == crate::overlay::OverlayMode::SessionList {
                        self.pending_scope.request(crate::redraw::RedrawScope::Full);
                    }
                    changed = true;
                }
                DataResult::CheckpointDetail { title, result }
                | DataResult::CheckpointChain { title, result } => {
                    match result {
                        Ok(text) => {
                            self.modals
                                .push(Box::new(crate::file_viewer::FileViewer::new(title, &text)));
                        }
                        Err(err) => {
                            self.app.notice.set(format!("{title}: {err}"));
                        }
                    }
                    changed = true;
                }
                DataResult::Detail { key, title, result } => {
                    if self
                        .app
                        .screen
                        .detail_inflight
                        .as_ref()
                        .is_some_and(|(pending, _)| *pending == key)
                    {
                        self.app.screen.detail_inflight = None;
                    }
                    match result {
                        Ok(lines) => {
                            self.app.screen.detail = Some(DetailCache {
                                key,
                                title,
                                lines,
                                at: Instant::now(),
                            });
                        }
                        Err(err) => {
                            self.app.notice.set(format!("{title}: {err}"));
                        }
                    }
                    changed = true;
                }
                DataResult::Sidebar {
                    execution_id,
                    fetch,
                } => {
                    if self.sidebar_inflight_execution.as_deref() == Some(execution_id.as_str()) {
                        self.sidebar_inflight_execution = None;
                    }
                    if self.sidebar_fetch_session.as_deref() != Some(execution_id.as_str()) {
                        // Fetched for a session the panel no longer
                        // shows; merging would paint another session's
                        // files into this one.
                        continue;
                    }
                    self.sidebar_fetched_at = Some(Instant::now());
                    self.merge_sidebar_fetch(fetch);
                    changed = true;
                }
            }
        }
        while let Ok(msg) = self.feedback_rx.try_recv() {
            match msg {
                Feedback::Notice(text) => self.app.notice.set(text),
                Feedback::Refresh(kind) => self.invalidate(kind),
                Feedback::RefreshSidebar => {
                    self.sidebar_fetched_at = None;
                }
                Feedback::Filter(query) => {
                    self.app.screen.list_filter = query;
                    self.app.screen.detail_scroll = 0;
                    self.request_detail_for_current();
                }
                Feedback::RebaseConfirm(selector) => {
                    self.confirm_file_sync_rebase(&selector);
                }
            }
            changed = true;
        }
        // Keep finished handles from growing without bound.
        self.tasks.retain(|task| !task.is_finished());
        changed
    }

    pub(crate) fn current_data(&self) -> ScreenData {
        self.app.screen.current_data()
    }

    pub(crate) fn display_data(&self) -> ScreenData {
        self.app.screen.display_data()
    }

    /// Session whose scrollback the history overlay opens: the live session
    /// while one is attached, otherwise the row selected on the executions
    /// screen.
    pub(crate) fn history_session_id(&self) -> Option<String> {
        if let Some(session) = self.sessions.active() {
            if let Some(id) = session.session_id() {
                return Some(id.to_owned());
            }
        }
        let selected = self.app.screen.navigation.selected();
        match self.display_data() {
            ScreenData::Executions(rows) => rows
                .get(selected.min(rows.len().saturating_sub(1)))
                .map(|row| row.id.clone()),
            _ => None,
        }
    }

    /// Load one page of the overlay's scrollback on a background task and
    /// send it back through the data channel. `before` is `None` for the tail
    /// page and the previous page's cursor for the one behind it.
    pub(crate) fn request_history_page(&mut self, before: Option<i64>) {
        let Some(session_id) = self.history.session_id().map(str::to_owned) else {
            return;
        };
        let client = self.client.clone();
        let tx = self.data_tx.clone();
        let earlier = before.is_some();
        let handle = tokio::spawn(async move {
            let result = crate::replay::replay_scrollack_page(
                &client,
                &session_id,
                before,
                crate::replay::REPLAY_PAGE_LIMIT,
            )
            .await;
            let _ = tx.send(DataResult::History {
                session_id,
                earlier,
                result,
            });
        });
        self.tasks.push(handle);
    }
}
