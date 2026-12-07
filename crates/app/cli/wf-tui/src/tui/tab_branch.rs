//! Branch and session-tree tabs for the TUI shell.
//!
//! Two branch kinds coexist: checkpoint branches restore state into new tabs
//! so the source keeps running untouched, while in-tree jumps move the
//! conversation-tree head inside the same session with no new execution.
//! The tree browser only reads history and bookmarks; writes go through the
//! conversation-tree endpoints.

use crate::overlay::OverlayMode;
use crate::session_tabs::SessionTab;

use super::data_cache::DataResult;
use super::TuiApp;

impl TuiApp {
    /// Open the session tree browser for the active session and fetch its
    /// model on a background task; the placeholder paints until it lands.
    pub(crate) fn open_session_tree(&mut self) {
        let Some(session_id) = self
            .sessions
            .active()
            .and_then(|session| session.session_id())
            .map(str::to_owned)
        else {
            self.app.notice.set("no active session for the tree");
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        };
        self.session_tree.open(session_id.clone());
        self.session_tree
            .set_bookmarks(Self::tree_bookmark_ids(&session_id));
        self.request_session_tree();
        self.overlay = OverlayMode::SessionTree;
        self.pending_scope.request(crate::redraw::RedrawScope::Full);
    }

    /// Bookmarked node ids for one session from the persisted file.
    pub(crate) fn tree_bookmark_ids(session_id: &str) -> Vec<String> {
        crate::tab_persistence::load_bookmarks()
            .bookmarks
            .into_iter()
            .filter(|bookmark| bookmark.session_id == session_id)
            .map(|bookmark| bookmark.node_id)
            .collect()
    }

    /// Toggle the bookmark on the tree selection and persist it. Marking is
    /// client-side only: stale ids simply match nothing on reopen.
    pub(crate) fn toggle_tree_bookmark(&mut self) {
        let Some(session_id) = self.session_tree.session_id().map(str::to_owned) else {
            return;
        };
        let Some((node_id, label, marked)) = self.session_tree.toggle_bookmark_selected() else {
            self.app.notice.set("tree: nothing selected".to_string());
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        };
        let mut saved = crate::tab_persistence::load_bookmarks();
        if marked {
            saved.bookmarks.push(crate::tab_persistence::SavedBookmark {
                session_id: session_id.clone(),
                node_id: node_id.clone(),
                label,
                created_ms: self.now_ms(),
            });
            self.app.notice.set(format!(
                "tree: bookmarked {}",
                crate::screens::short_id(&node_id)
            ));
        } else {
            saved.bookmarks.retain(|bookmark| {
                !(bookmark.session_id == session_id && bookmark.node_id == node_id)
            });
            self.app.notice.set(format!(
                "tree: unmarked {}",
                crate::screens::short_id(&node_id)
            ));
        }
        crate::tab_persistence::save_bookmarks(&saved);
        self.pending_scope.request(crate::redraw::RedrawScope::Full);
    }

    /// Move the conversation-tree head to the selected node inside the same
    /// session. Linear and checkpoint-only sessions have no tree head, so
    /// the endpoint rejection surfaces as a notice instead of a new tab.
    pub(crate) async fn jump_tree_to_selected(&mut self) {
        let Some(session_id) = self.session_tree.session_id().map(str::to_owned) else {
            self.app.notice.set("tree: no session for in-tree jump");
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        };
        let Some(node) = self.session_tree.selected_node().cloned() else {
            self.app.notice.set("tree: nothing selected");
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        };
        if node.kind == crate::session_tree::TreeNodeKind::Checkpoint {
            self.app
                .notice
                .set("tree: checkpoints cannot be a head; pick a message row");
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        }
        let node_id = node.id.clone();
        let short = crate::screens::short_id(&node_id);
        let outcome: Result<serde_json::Value, String> = self
            .client
            .post_json(
                &format!("/api/v1/chat/sessions/{session_id}/leaf"),
                &serde_json::json!({ "node_id": node_id }),
            )
            .await
            .map_err(|err| err.to_string());
        match outcome {
            Ok(_) => {
                self.app.notice.set(format!(
                    "tree head moved to {short} (in-tree; next turn continues here)"
                ));
                self.request_session_tree();
            }
            Err(err) => {
                self.app.notice.set(format!("tree jump failed: {err}"));
            }
        }
        self.pending_scope.request(crate::redraw::RedrawScope::Full);
    }

    /// Branch the active session from its latest checkpoint into a new tab.
    /// Restore lands as a new commit under a fresh execution id; the source
    /// tab keeps running untouched. This is a checkpoint branch, never an
    /// in-place tree jump, and the notice says so explicitly.
    pub(crate) async fn branch_latest(&mut self) {
        let Some(source) = self
            .sessions
            .active()
            .and_then(|session| session.session_id())
            .map(str::to_owned)
        else {
            self.app.notice.set("no active session to branch");
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        };
        let target = self.branch_restore_target(&source).await;
        let Some((checkpoint_id, is_loop, _timestamp)) = target else {
            self.app.notice.set(format!(
                "no checkpoints yet in {}; send a turn first",
                crate::screens::short_id(&source)
            ));
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        };
        let restore = self
            .restore_checkpoint(&source, &checkpoint_id, is_loop)
            .await;
        match restore {
            Ok(new_id) => {
                let short_source = crate::screens::short_id(&source);
                let short_new = crate::screens::short_id(&new_id);
                let short_cp = crate::screens::short_id(&checkpoint_id);
                self.open_tab_for_session(new_id.clone(), Some(source), None)
                    .await;
                Self::mark_branch_title(self.sessions.active_tab_mut(), &new_id, &short_source);
                self.app.notice.set(format!(
                    "checkpoint-branched {short_source} at {short_cp} into new tab {short_new} (new execution; use in-tree jump to stay in place)"
                ));
            }
            Err(err) => {
                self.app.notice.set(format!("branch failed: {err}"));
            }
        }
        self.pending_scope.request(crate::redraw::RedrawScope::Full);
    }

    /// Restore `checkpoint_id` of `source` as a new commit under a fresh
    /// execution id. History is never rewritten; the source keeps running.
    /// Returns the new execution id, trying the agent-loop endpoint first
    /// and falling back to the execution endpoint.
    pub(crate) async fn restore_checkpoint(
        &self,
        source: &str,
        checkpoint_id: &str,
        is_loop: bool,
    ) -> Result<String, String> {
        // Try the known domain first, then the other one: checkpoint ids
        // are unique per domain, so exactly one endpoint can serve them.
        let attempts = if is_loop {
            [true, false]
        } else {
            [false, true]
        };
        let mut last_err = format!("unknown checkpoint {checkpoint_id}");
        for attempt_loop in attempts {
            let outcome = if attempt_loop {
                self.client
                    .post_json::<_, serde_json::Value>(
                        &format!(
                            "/api/v1/agent-loops/{source}/checkpoints/{checkpoint_id}/restore"
                        ),
                        &serde_json::json!({}),
                    )
                    .await
                    .map(|value| {
                        value
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or(checkpoint_id)
                            .to_string()
                    })
                    .map_err(|err| err.to_string())
            } else {
                self.client
                    .post_json::<_, serde_json::Value>(
                        &format!("/api/v1/executions/checkpoints/{checkpoint_id}/restore"),
                        &serde_json::json!({}),
                    )
                    .await
                    .map(|value| {
                        value
                            .get("execution_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or(checkpoint_id)
                            .to_string()
                    })
                    .map_err(|err| err.to_string())
            };
            match outcome {
                Ok(new_id) => return Ok(new_id),
                Err(err) => last_err = err,
            }
        }
        Err(last_err)
    }

    /// Origin note for a branch tab: the tab strip is the visible top of
    /// the new page, so the source short id rides in the title. The title
    /// stays default-eligible, so content-based auto-naming may replace it
    /// later without any extra bookkeeping.
    pub(crate) fn mark_branch_title(
        tab: Option<&mut SessionTab>,
        new_id: &str,
        short_source: &str,
    ) {
        if let Some(tab) = tab {
            tab.title = format!(
                "{} (from {})",
                crate::screens::short_id(new_id),
                short_source
            );
        }
    }

    /// Latest checkpoint of `source`: agent-loop chain first, execution
    /// chain as fallback. Returns the checkpoint id, which domain served
    /// it, and its timestamp for branch messaging.
    pub(crate) async fn branch_restore_target(&self, source: &str) -> Option<(String, bool, i64)> {
        // Timestamp decides the latest checkpoint, never chain position.
        let pick_latest = |value: serde_json::Value| -> Option<(String, i64)> {
            crate::session_tree::checkpoint_points(&value)
                .into_iter()
                .map(|point| (point.id, point.timestamp))
                .max_by_key(|(_, timestamp)| *timestamp)
        };
        if let Ok(view) = self.client.agent_loop_checkpoints_chain(source).await {
            let value = serde_json::to_value(&view).unwrap_or(serde_json::Value::Null);
            if let Some((id, timestamp)) = pick_latest(value) {
                return Some((id, true, timestamp));
            }
        }
        if let Ok(view) = self.client.execution_checkpoints_chain(source).await {
            let value = serde_json::to_value(&view).unwrap_or(serde_json::Value::Null);
            if let Some((id, timestamp)) = pick_latest(value) {
                return Some((id, false, timestamp));
            }
        }
        None
    }

    /// Load the tree model for the open tree overlay on a background task.
    ///
    /// Tree sessions are read from the conversation-tree snapshot plus its
    /// active path; linear sessions fall back to conversation records and the
    /// checkpoint chain. The newest messages win under the node cap.
    pub(crate) fn request_session_tree(&mut self) {
        let Some(session_id) = self.session_tree.session_id().map(str::to_owned) else {
            return;
        };
        let client = self.client.clone();
        let tx = self.data_tx.clone();
        self.tasks.push(tokio::spawn(async move {
            let snapshot_url = format!("/api/v1/chat/sessions/{session_id}");
            if let Ok(snapshot) = client.get_json::<serde_json::Value>(&snapshot_url).await {
                if snapshot
                    .get("nodes")
                    .and_then(|value| value.as_array())
                    .is_some()
                {
                    let leaf = snapshot
                        .get("active_leaf")
                        .and_then(|value| value.as_str())
                        .map(str::to_owned);
                    let path_url = match leaf.as_deref() {
                        Some(leaf) => {
                            format!("/api/v1/chat/sessions/{session_id}/path?leaf={leaf}")
                        }
                        None => format!("/api/v1/chat/sessions/{session_id}/path"),
                    };
                    let path = client
                        .get_json::<serde_json::Value>(&path_url)
                        .await
                        .unwrap_or(serde_json::Value::Array(Vec::new()));
                    if let Some(tree) =
                        crate::session_tree::conversation_tree_from_snapshot(&snapshot)
                    {
                        let messages = crate::session_tree::messages_from_path(&path);
                        let dirty = crate::session_tree::dirty_nodes_from_snapshot(&snapshot);
                        let assembled = crate::session_tree::assemble_conversation_tree(
                            &tree,
                            &messages,
                            tree.active_leaf.as_deref(),
                            &dirty,
                        );
                        let _ = tx.send(DataResult::SessionTree {
                            session_id: session_id.clone(),
                            result: Ok(assembled),
                        });
                        let _ = tx.send(DataResult::TreeShape {
                            session_id,
                            tree: true,
                        });
                        return;
                    }
                }
            }

            let records = crate::replay::conversation_records(&client, &session_id).await;
            let total_messages = records.len();
            let chain = if let Ok(view) = client.agent_loop_checkpoints_chain(&session_id).await {
                serde_json::to_value(&view).ok()
            } else if let Ok(view) = client.execution_checkpoints_chain(&session_id).await {
                serde_json::to_value(&view).ok()
            } else {
                None
            };
            let checkpoints = chain
                .as_ref()
                .map(crate::session_tree::checkpoint_points)
                .unwrap_or_default();
            let iterations = if records.is_empty() {
                crate::replay::iteration_details(&client, &session_id).await
            } else {
                Vec::new()
            };
            let (nodes, truncated) =
                crate::session_tree::assemble_tree(&records, &checkpoints, &iterations);
            let _ = tx.send(DataResult::SessionTree {
                session_id,
                result: Ok(crate::session_tree::AssembledTree {
                    nodes,
                    truncated,
                    total_messages,
                }),
            });
        }));
    }

    /// Checkpoint-branch the tree selection into a new tab: restore the nearest
    /// checkpoint at-or-before the selected node, open the new execution as
    /// a child tab of the source session, and prefill user-message text so
    /// it can be edited and resent. Failures keep the tree open with its
    /// selection; success closes the tree and lands in the new tab.
    /// Resolve the file commit id linked to a state checkpoint, if any.
    pub(crate) async fn resolve_state_file_commit(&self, checkpoint_id: &str) -> Option<String> {
        let url = format!("/api/v1/file-checkpoint/state-links?ids={}", checkpoint_id);
        let value: serde_json::Value = self.client.get_json(&url).await.ok()?;
        let arr = value.as_array()?;
        let first = arr.first()?;
        if first.get("state").and_then(|v| v.as_str()) != Some("linked") {
            return None;
        }
        first
            .get("file_commit_id")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
    }

    pub(crate) async fn branch_from_tree_with_scope(
        &mut self,
        scope: crate::session_tree::RestoreScope,
    ) {
        let Some(source) = self.session_tree.session_id().map(str::to_owned) else {
            self.app.notice.set("tree: no session to branch");
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        };
        let Some(node) = self.session_tree.selected_node().cloned() else {
            self.app.notice.set("tree: nothing selected");
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        };
        let Some(checkpoint_id) = node.checkpoint_id.clone() else {
            self.app.notice.set(
                "tree: no checkpoint at or before this point yet — send a turn first".to_string(),
            );
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        };
        let short_source = crate::screens::short_id(&source);
        let short_cp = crate::screens::short_id(&checkpoint_id);
        let mut notices: Vec<String> = Vec::new();
        let mut new_id: Option<String> = None;

        // History restore (state) unless workspace-only.
        if scope != crate::session_tree::RestoreScope::Workspace {
            match self.restore_checkpoint(&source, &checkpoint_id, true).await {
                Ok(id) => {
                    new_id = Some(id);
                    notices.push(format!(
                        "checkpoint-branched {short_source} at {short_cp} into a new tab (new execution)"
                    ));
                }
                Err(err) => {
                    self.app
                        .notice
                        .set(format!("checkpoint branch failed: {err}"));
                    self.pending_scope.request(crate::redraw::RedrawScope::Full);
                    return;
                }
            }
        }

        // Workspace restore unless history-only.
        if scope != crate::session_tree::RestoreScope::History {
            // Resolve the linked file commit via the state->file link.
            let file_commit = self.resolve_state_file_commit(&checkpoint_id).await;
            match file_commit {
                Some(commit) => {
                    let entity = source.clone();
                    let body = serde_json::json!({
                        "entity": entity,
                        "checkpoint": commit,
                    });
                    match self
                        .client
                        .post_json::<_, serde_json::Value>("/api/v1/file-checkpoint/restore", &body)
                        .await
                    {
                        Ok(value) => {
                            let restored =
                                value.get("restored").and_then(|v| v.as_u64()).unwrap_or(0);
                            notices.push(format!(
                                "workspace restored ({restored} file(s)) from {short_cp}"
                            ));
                        }
                        Err(err) => {
                            notices.push(format!("workspace restore failed: {err}"));
                        }
                    }
                }
                None => {
                    notices.push(format!(
                        "no linked workspace commit for {short_cp}; workspace unchanged"
                    ));
                }
            }
        }

        // Land in the new tab when state was restored.
        if let Some(id) = new_id {
            let prefill = (node.kind == crate::session_tree::TreeNodeKind::User)
                .then(|| node.full_text.clone())
                .filter(|text| !text.trim().is_empty());
            self.session_tree.close();
            self.overlay = OverlayMode::None;
            self.open_tab_for_session(id.clone(), Some(source.clone()), prefill)
                .await;
            Self::mark_branch_title(
                self.sessions.active_tab_mut(),
                &id,
                &crate::screens::short_id(&source),
            );
        } else {
            // Workspace-only: close the tree, stay on the current tab.
            self.session_tree.close();
            self.overlay = OverlayMode::None;
        }
        self.app.notice.set(notices.join("; "));
        self.pending_scope.request(crate::redraw::RedrawScope::Full);
    }
}

impl TuiApp {
    /// Undo the most recent tree surgery in the open browser session, then
    /// refresh the browser. Version conflicts surface as a notice; the
    /// browser keeps its selection and the user retries explicitly.
    pub(crate) async fn undo_tree_surgery(&mut self) {
        let Some(session_id) = self.session_tree.session_id().map(str::to_owned) else {
            self.app.notice.set("tree: no session for undo");
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        };
        let outcome: Result<serde_json::Value, String> = self
            .client
            .post_json(
                &format!("/api/v1/chat/sessions/{session_id}/undo"),
                &serde_json::json!({}),
            )
            .await
            .map_err(|err| err.to_string());
        match outcome {
            Ok(_) => {
                self.app.notice.set("tree: undid the last surgery");
                self.request_session_tree();
            }
            Err(err) => {
                self.app.notice.set(format!("tree undo failed: {err}"));
            }
        }
        self.pending_scope.request(crate::redraw::RedrawScope::Full);
    }

    /// Acknowledge the selected node's stale baseline: the answer stays as
    /// is and stops counting as dirty. Human-written replies are never
    /// overwritten by a later step, acknowledged or not.
    pub(crate) async fn acknowledge_tree_node(&mut self) {
        let Some(session_id) = self.session_tree.session_id().map(str::to_owned) else {
            self.app.notice.set("tree: no session to acknowledge in");
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        };
        let Some(node) = self.session_tree.selected_node().cloned() else {
            self.app.notice.set("tree: nothing selected");
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        };
        let node_id = node.id.clone();
        let outcome: Result<serde_json::Value, String> = self
            .client
            .post_json(
                &format!("/api/v1/chat/sessions/{session_id}/nodes/{node_id}/acknowledge"),
                &serde_json::json!({}),
            )
            .await
            .map_err(|err| err.to_string());
        match outcome {
            Ok(_) => {
                self.app.notice.set(format!(
                    "tree: acknowledged {} (stays, no longer dirty)",
                    crate::screens::short_id(&node_id)
                ));
                self.request_session_tree();
            }
            Err(err) => {
                self.app
                    .notice
                    .set(format!("tree acknowledge failed: {err}"));
            }
        }
        self.pending_scope.request(crate::redraw::RedrawScope::Full);
    }

    /// Regenerate the selected node only. Single is the only way to stop
    /// halfway: forward always walks the whole stale run behind the node.
    pub(crate) async fn step_tree_single(&mut self) {
        let Some(node_id) = self
            .session_tree
            .selected_node()
            .map(|node| node.id.clone())
        else {
            self.app.notice.set("tree: nothing selected");
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        };
        self.start_tree_step(serde_json::json!({ "mode": "single", "node_id": node_id }))
            .await;
    }

    /// Regenerate from the first stale answer on the selected path down to
    /// its end. Children stay stale after a parent regenerates even when
    /// the new body matches, so forward runs to the end of the stale run.
    pub(crate) async fn step_tree_forward(&mut self) {
        let leaf = self
            .session_tree
            .selected_node()
            .map(|node| node.id.clone());
        let mut body = serde_json::json!({ "mode": "forward" });
        if let Some(leaf) = leaf {
            body["leaf"] = serde_json::Value::String(leaf);
        }
        self.start_tree_step(body).await;
    }

    /// Start one step job and follow its stream until it settles. Progress
    /// lands in the notice line; the terminal frame refreshes the browser.
    /// The job id filters the shared session stream so overlapping
    /// activity on the session cannot complete a foreign job.
    async fn start_tree_step(&mut self, body: serde_json::Value) {
        let Some(session_id) = self.session_tree.session_id().map(str::to_owned) else {
            self.app.notice.set("tree: no session to step");
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        };
        let handle: Result<serde_json::Value, String> = self
            .client
            .post_json(&format!("/api/v1/chat/sessions/{session_id}/step"), &body)
            .await
            .map_err(|err| err.to_string());
        let job_id = handle
            .as_ref()
            .ok()
            .and_then(|value| value.get("job_id"))
            .and_then(|id| id.as_str())
            .unwrap_or_default()
            .to_string();
        let plan_len = handle
            .as_ref()
            .ok()
            .and_then(|value| value.get("plan"))
            .and_then(|plan| plan.as_array())
            .map(|plan| plan.len())
            .unwrap_or(0);
        if handle.is_err() {
            self.app.notice.set(format!(
                "tree step failed: {}",
                handle.err().unwrap_or_default()
            ));
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        }
        if job_id.is_empty() || plan_len == 0 {
            self.app.notice.set("tree: nothing stale on this path");
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        }
        self.app.notice.set(format!(
            "tree step running ({plan_len} stale) — progress lands here"
        ));
        self.pending_scope.request(crate::redraw::RedrawScope::Full);
        let client = self.client.clone();
        let tx = self.data_tx.clone();
        self.tasks.push(tokio::spawn(async move {
            let summary = follow_tree_step(&client, &session_id, &job_id).await;
            let _ = tx.send(crate::tui::data_cache::DataResult::TreeStepSettled {
                session_id,
                summary,
            });
        }));
    }

    /// Cancel the in-flight tree turn of the active tab, if any. Aborting
    /// the follow task alone would leave the server generating; the cancel
    /// call stops the driver.
    pub(crate) async fn cancel_active_tree_turn(&mut self) {
        let Some(controller) = self.sessions.active_mut() else {
            self.app.notice.set("tree: no active session");
            self.pending_scope.request(crate::redraw::RedrawScope::Full);
            return;
        };
        controller.cancel_tree_turn().await;
        self.pending_scope.request(crate::redraw::RedrawScope::Full);
    }
}

/// Follow one step job on the session stream until it settles. Returns the
/// notice text for the terminal frame; progress frames stay silent here
/// because the notice line already announced the run.
async fn follow_tree_step(client: &wf_client::WfClient, session_id: &str, job_id: &str) -> String {
    use futures::StreamExt;
    let stream = match client
        .get_stream(&wf_client::sse::endpoints::chat_session_stream(session_id))
        .await
    {
        Ok(stream) => stream,
        Err(error) => return format!("tree step follow failed: {error}"),
    };
    let mut stream = Box::pin(stream);
    while let Some(frame) = stream.next().await {
        let Ok(frame) = frame else {
            break;
        };
        let data = &frame.data;
        let frame_job = data
            .get("job_id")
            .and_then(|id| id.as_str())
            .unwrap_or_default();
        if frame_job != job_id {
            continue;
        }
        match frame.event.as_str() {
            "step.completed" | "step.stopped" => {
                let reason = data
                    .get("reason")
                    .and_then(|reason| reason.as_str())
                    .unwrap_or("done");
                return format!("tree step finished ({reason})");
            }
            _ => {}
        }
    }
    "tree step stream ended before the job settled".to_string()
}
