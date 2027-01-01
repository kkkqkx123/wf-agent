//! Panel candidates: fetch profiles, skills, workflows and auth.

use super::auth::parse_auth_row;
use super::*;
use crate::footer::FooterRoute;
use crate::interactive::{InteractiveController, InteractiveEvent, PanelPayload};
use tui_components::footer::PanelState;
use tui_components::panels::{
    AuthPanel, AuthSessionView, ModelPanel, SkillPanel, WorkflowPanel, WorkflowSummaryRow,
};

impl InteractiveController {
    /// Drop the private candidate caches whose rows belong to a refreshed
    /// screen so an open panel's next open refetches instead of serving the
    /// 30-second TTL window.
    pub(crate) fn invalidate_panel_caches(&mut self, kind: crate::screens::ScreenKind) {
        use crate::screens::ScreenKind;
        match kind {
            ScreenKind::Settings => {
                self.panel_profiles_at = None;
                self.panel_auth_at = None;
            }
            ScreenKind::Catalog => {
                self.panel_skills_at = None;
                self.panel_workflows_at = None;
            }
            ScreenKind::Workflow => {
                self.panel_workflows_at = None;
            }
            _ => {}
        }
    }

    /// Apply landed candidates to the cache and to the open panel. Results
    /// for a route the user already left are dropped.
    pub(crate) fn apply_panel_candidates(&mut self, route: FooterRoute, payload: PanelPayload) {
        match payload {
            PanelPayload::Profiles { profiles, default } => {
                self.panel_profiles = profiles;
                self.panel_profiles_at = Some(std::time::Instant::now());
                if default.is_some() {
                    self.panel_default_profile = default;
                }
                if self.footer.route != FooterRoute::Model {
                    return;
                }
                let panel = ModelPanel::new(&self.panel_profiles, self.model_override.as_deref());
                self.footer.panel = Some(PanelState::Model(panel));
            }
            PanelPayload::Skills(skills) => {
                self.panel_skills = skills;
                self.panel_skills_at = Some(std::time::Instant::now());
                if self.footer.route != FooterRoute::Skill {
                    return;
                }
                let panel = SkillPanel::new(&self.panel_skills);
                self.footer.panel = Some(PanelState::Skill(panel));
            }
            PanelPayload::Workflows(workflows) => {
                self.panel_workflows = workflows;
                self.panel_workflows_at = Some(std::time::Instant::now());
                if self.footer.route != FooterRoute::Workflow {
                    return;
                }
                let panel = WorkflowPanel::new(&self.panel_workflows);
                self.footer.panel = Some(PanelState::Workflow(panel));
            }
            PanelPayload::MentionFiles(entries) => {
                self.panel_mention_files = entries;
                self.refresh_mention_entries();
            }
            PanelPayload::Auth(rows) => {
                self.panel_auth_at = Some(std::time::Instant::now());
                if rows.is_empty() && !self.panel_auth.is_empty() {
                    // A refresh landed (login / logout): keep the cache warm
                    // only when it actually carried rows.
                    self.panel_auth.clear();
                } else if !rows.is_empty() {
                    self.panel_auth = rows;
                }
                if self.footer.route != FooterRoute::Auth {
                    return;
                }
                let session = match self.footer.panel.as_ref() {
                    Some(PanelState::Auth(panel)) => panel.session().cloned(),
                    _ => None,
                };
                let mut panel = AuthPanel::new(&self.panel_auth);
                panel.set_session(session);
                self.footer.panel = Some(PanelState::Auth(panel));
            }
            PanelPayload::AuthSession {
                session_id,
                lines,
                awaiting_input,
                poll_secs,
                secret,
                options,
                outcome,
                error,
            } => {
                let outcome = outcome.as_deref().unwrap_or_default();
                if self.footer.route != FooterRoute::Auth {
                    return;
                }
                match outcome {
                    "completed" => {
                        self.panel_auth.clear();
                        if let Some(PanelState::Auth(panel)) = self.footer.panel.as_mut() {
                            panel.set_session(None);
                        }
                        self.fetch_panel_auth();
                        self.footer.show_notice(format!("logged in: {session_id}"));
                    }
                    "failed" => {
                        if let Some(PanelState::Auth(panel)) = self.footer.panel.as_mut() {
                            panel.set_session(None);
                        }
                        let message = error.unwrap_or_else(|| "login failed".to_string());
                        self.footer.show_notice(format!("login failed: {message}"));
                    }
                    "cancelled" => {
                        if let Some(PanelState::Auth(panel)) = self.footer.panel.as_mut() {
                            panel.set_session(None);
                        }
                    }
                    _ => {
                        let provider_id = match self.footer.panel.as_ref() {
                            Some(PanelState::Auth(panel)) => {
                                panel.session().map(|s| s.provider_id.clone())
                            }
                            _ => None,
                        }
                        .unwrap_or_default();
                        let view = AuthSessionView {
                            session_id: session_id.clone(),
                            provider_id,
                            lines,
                            awaiting_input: awaiting_input.clone(),
                            poll_secs,
                            secret,
                            options,
                        };
                        if let Some(PanelState::Auth(panel)) = self.footer.panel.as_mut() {
                            panel.set_session(Some(view));
                        }
                        if awaiting_input.is_some() {
                            self.footer.show_notice(
                                "type input + Enter to submit, Esc to cancel".to_string(),
                            );
                        } else {
                            let delay = poll_secs.unwrap_or(AUTH_POLL_FALLBACK_SECS);
                            self.poll_auth_session(&session_id, delay);
                        }
                    }
                }
            }
            PanelPayload::MentionEntities { query, entries } => {
                self.mention_search_inflight = false;
                // A response for an outdated query never replaces the
                // candidates of the query under the cursor.
                let current = self.footer.composer.mention_query();
                if current.as_deref() != Some(query.as_str()) {
                    return;
                }
                self.panel_mention_entities = entries;
                self.refresh_mention_entries();
            }
        }
        let _ = route;
    }

    /// Load the model profiles for the model panel plus the server
    /// default id so unselected thinking checks use the real default.
    pub(crate) fn fetch_panel_profiles(&mut self) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let profiles = client
                .get_json::<serde_json::Value>("/api/v1/llm/profiles")
                .await;
            let default = client
                .get_json::<serde_json::Value>("/api/v1/llm/profiles/default")
                .await
                .ok()
                .and_then(|v| {
                    v.get("data")
                        .and_then(|d| d.get("id"))
                        .or_else(|| v.get("id"))
                        .and_then(|id| id.as_str())
                        .map(str::to_string)
                })
                .filter(|id| !id.trim().is_empty());
            match profiles {
                Ok(value) => {
                    let profiles = items_of(&value)
                        .iter()
                        .filter_map(parse_profile)
                        .collect::<Vec<_>>();
                    let _ = tx.send(InteractiveEvent::PanelCandidates {
                        route: FooterRoute::Model,
                        payload: PanelPayload::Profiles { profiles, default },
                    });
                }
                Err(err) => {
                    let _ = tx.send(InteractiveEvent::PanelFailed {
                        route: FooterRoute::Model,
                        error: err.to_string(),
                    });
                }
            }
        });
    }

    /// Load the skills for the skill panel.
    pub(crate) fn fetch_panel_skills(&mut self) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            match client.get_json::<serde_json::Value>("/api/v1/skills").await {
                Ok(value) => {
                    let parsed = items_of(&value)
                        .into_iter()
                        .map(serde_json::from_value::<wf_types::skill::SkillMetadata>)
                        .collect::<Result<Vec<_>, _>>();
                    match parsed {
                        Ok(skills) => {
                            let _ = tx.send(InteractiveEvent::PanelCandidates {
                                route: FooterRoute::Skill,
                                payload: PanelPayload::Skills(skills),
                            });
                        }
                        Err(err) => {
                            let _ = tx.send(InteractiveEvent::PanelFailed {
                                route: FooterRoute::Skill,
                                error: format!("invalid skill list: {err}"),
                            });
                        }
                    }
                }
                Err(err) => {
                    let _ = tx.send(InteractiveEvent::PanelFailed {
                        route: FooterRoute::Skill,
                        error: err.to_string(),
                    });
                }
            }
        });
    }

    /// Load the workflow summaries for the workflow panel.
    pub(crate) fn fetch_panel_workflows(&mut self) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            match client
                .get_json::<serde_json::Value>("/api/v1/workflows/summaries")
                .await
            {
                Ok(value) => {
                    let workflows = WorkflowSummaryRow::rows_for(&value);
                    let _ = tx.send(InteractiveEvent::PanelCandidates {
                        route: FooterRoute::Workflow,
                        payload: PanelPayload::Workflows(workflows),
                    });
                }
                Err(err) => {
                    let _ = tx.send(InteractiveEvent::PanelFailed {
                        route: FooterRoute::Workflow,
                        error: err.to_string(),
                    });
                }
            }
        });
    }

    /// Load the declared LLM auth surfaces for the auth panel.
    pub(crate) fn fetch_panel_auth(&mut self) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            match client
                .get_json::<serde_json::Value>("/api/v1/llm/auth")
                .await
            {
                Ok(value) => {
                    let rows = items_of(&value)
                        .iter()
                        .filter_map(parse_auth_row)
                        .collect::<Vec<_>>();
                    let _ = tx.send(InteractiveEvent::PanelCandidates {
                        route: FooterRoute::Auth,
                        payload: PanelPayload::Auth(rows),
                    });
                }
                Err(err) => {
                    let _ = tx.send(InteractiveEvent::PanelFailed {
                        route: FooterRoute::Auth,
                        error: err.to_string(),
                    });
                }
            }
        });
    }

    // ── auth login sessions ───────────────────────────────────────────
}
