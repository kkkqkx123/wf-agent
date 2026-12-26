use std::path::Path;

use wf_types::workspace_collaboration::{
    SessionWorkspaceBinding, SessionWorkspaceMode, WorkspaceCoordinatorEvent, WorkspaceSessionInfo,
};

use super::{
    atomic_write_private, ensure_private_dir, mtime_ms, now_ms, SessionEntry, WorkspaceCoordinator,
};

impl WorkspaceCoordinator {
    /// Register or refresh a session in this workspace.
    pub fn register_session(
        &self,
        session_id: &str,
        title: Option<String>,
        workspace_root: Option<&Path>,
        mode: SessionWorkspaceMode,
        binding: Option<SessionWorkspaceBinding>,
    ) -> WorkspaceSessionInfo {
        let now = now_ms();
        let root = workspace_root
            .map(super::normalize_workspace_root)
            .unwrap_or_else(|| self.inner.root.clone());
        let info = WorkspaceSessionInfo {
            session_id: session_id.to_string(),
            title,
            workspace_root: root.to_string_lossy().into_owned(),
            mode,
            active: true,
            last_seen_at: now,
            executions: Vec::new(),
            binding,
        };
        self.inner.sessions.insert(
            session_id.to_string(),
            SessionEntry {
                info: info.clone(),
                registered_at: now,
                active: true,
            },
        );
        self.inner
            .execution_owner
            .entry(session_id.to_string())
            .or_insert_with(|| session_id.to_string());
        self.write_session_lease(&info);
        self.emit(WorkspaceCoordinatorEvent::SessionChanged {
            workspace_root: self.inner.root.to_string_lossy().into_owned(),
            session: info.clone(),
        });
        info
    }

    /// Ensure a session entry exists without overwriting its title or binding.
    pub fn ensure_session(
        &self,
        session_id: &str,
        title: Option<String>,
        workspace_root: Option<&Path>,
    ) {
        if self.inner.sessions.contains_key(session_id) {
            self.heartbeat_session(session_id);
            return;
        }
        self.register_session(
            session_id,
            title,
            workspace_root,
            SessionWorkspaceMode::Shared,
            None,
        );
    }

    pub fn update_session_title(&self, session_id: &str, title: impl Into<String>) {
        let title = title.into();
        let updated = if let Some(mut entry) = self.inner.sessions.get_mut(session_id) {
            entry.info.title = Some(title);
            entry.info.last_seen_at = now_ms();
            entry.active = true;
            Some(entry.info.clone())
        } else {
            None
        };
        if let Some(info) = updated {
            self.write_session_lease(&info);
            self.emit(WorkspaceCoordinatorEvent::SessionChanged {
                workspace_root: self.inner.root.to_string_lossy().into_owned(),
                session: info,
            });
        }
    }

    pub fn set_session_binding(&self, session_id: &str, binding: SessionWorkspaceBinding) {
        let updated = if let Some(mut entry) = self.inner.sessions.get_mut(session_id) {
            entry.info.mode = binding.mode;
            entry.info.binding = Some(binding);
            Some(entry.info.clone())
        } else {
            None
        };
        if let Some(info) = updated {
            self.write_session_lease(&info);
        }
    }

    /// Refresh the presence heartbeat for one session.
    pub fn heartbeat_session(&self, session_id: &str) {
        let info = if let Some(mut entry) = self.inner.sessions.get_mut(session_id) {
            entry.info.last_seen_at = now_ms();
            entry.active = true;
            Some(entry.info.clone())
        } else {
            None
        };
        if let Some(info) = info {
            self.write_session_lease(&info);
        }
    }

    /// Mark a session inactive and remove its lease record.
    pub fn unregister_session(&self, session_id: &str) {
        let removed = if let Some(mut entry) = self.inner.sessions.get_mut(session_id) {
            entry.active = false;
            entry.info.active = false;
            entry.info.last_seen_at = now_ms();
            Some(entry.info.clone())
        } else {
            None
        };
        self.remove_session_lease(session_id);
        self.inner
            .execution_owner
            .retain(|_, owner| owner != session_id);
        if let Some(info) = removed {
            self.emit(WorkspaceCoordinatorEvent::SessionChanged {
                workspace_root: self.inner.root.to_string_lossy().into_owned(),
                session: info,
            });
        }
    }

    /// Bind an execution to a session. The execution id may be the session's
    /// root execution or a child execution (sub-agent / workflow node).
    pub fn register_execution(
        &self,
        session_id: &str,
        execution_id: &str,
        parent_execution_id: Option<&str>,
    ) {
        if !self.inner.sessions.contains_key(session_id) {
            let root = self.inner.root.clone();
            self.ensure_session(session_id, None, Some(&root));
        }
        self.inner
            .execution_owner
            .insert(execution_id.to_string(), session_id.to_string());
        if let Some(parent) = parent_execution_id {
            if parent != execution_id {
                self.inner
                    .execution_owner
                    .entry(parent.to_string())
                    .or_insert_with(|| session_id.to_string());
            }
        }
        self.heartbeat_session(session_id);
        if let Some(mut entry) = self.inner.sessions.get_mut(session_id) {
            if !entry.info.executions.iter().any(|id| id == execution_id) {
                entry.info.executions.push(execution_id.to_string());
            }
        }
    }

    /// Register an execution without an explicit session. A child execution
    /// inherits the session of its parent so the same scheduling domain never
    /// reports internal conflicts; an unknown root becomes its own session.
    pub fn register_execution_fallback(
        &self,
        execution_id: &str,
        parent_execution_id: Option<&str>,
    ) -> Option<String> {
        if let Some(owner) = self.inner.execution_owner.get(execution_id) {
            return Some(owner.clone());
        }
        if let Some(parent) = parent_execution_id {
            if let Some(owner) = self.inner.execution_owner.get(parent) {
                let session_id = owner.clone();
                drop(owner);
                self.register_execution(&session_id, execution_id, Some(parent));
                return Some(session_id);
            }
            if self.inner.sessions.contains_key(parent) {
                let session_id = parent.to_string();
                self.register_execution(&session_id, execution_id, Some(parent));
                return Some(session_id);
            }
        }
        if self.inner.sessions.contains_key(execution_id) {
            self.register_execution(execution_id, execution_id, None);
            return Some(execution_id.to_string());
        }
        // Unknown root: coordinate it under its own implicit session so two
        // independent executions still see each other's writes.
        let root = self.inner.root.clone();
        self.ensure_session(execution_id, None, Some(&root));
        self.register_execution(execution_id, execution_id, None);
        Some(execution_id.to_string())
    }

    /// Resolve the owning session of an execution, following parent links
    /// recorded by earlier fallback registrations.
    pub fn resolve_session(&self, execution_id: &str) -> Option<String> {
        self.inner
            .execution_owner
            .get(execution_id)
            .map(|entry| entry.clone())
    }

    pub fn resolve_session_from_source(&self, source: &str) -> Option<String> {
        self.session_from_source(source)
    }

    pub(crate) fn session_from_source(&self, source: &str) -> Option<String> {
        let (_, hierarchy) = source.split_once(':')?;
        let root = hierarchy.split("/child:").next().unwrap_or(hierarchy);
        if self.inner.sessions.contains_key(root) {
            return Some(root.to_string());
        }
        if let Some(owner) = self.inner.execution_owner.get(root) {
            return Some(owner.clone());
        }
        None
    }

    pub fn session_title(&self, session_id: &str) -> Option<String> {
        self.inner
            .sessions
            .get(session_id)
            .and_then(|entry| entry.info.title.clone())
    }

    pub fn session_is_active(&self, session_id: &str) -> bool {
        let ttl = self.config().presence_ttl_ms as i64;
        if let Some(entry) = self.inner.sessions.get(session_id) {
            let now = now_ms();
            return entry.active && now.saturating_sub(entry.info.last_seen_at) <= ttl;
        }
        if let Some(external) = self
            .read_session_leases()
            .into_iter()
            .find(|info| info.session_id == session_id)
        {
            let now = now_ms();
            return external.active && now.saturating_sub(external.last_seen_at) <= ttl;
        }
        false
    }

    /// Drop execution-scoped observation baselines and ownership when an
    /// execution finishes or is cancelled.
    pub fn clear_execution(&self, execution_id: &str) {
        self.inner.observations.remove(execution_id);
        self.inner
            .reported_conflicts
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|key| !key.starts_with(&format!("{execution_id}|")));
    }

    /// Active and recently known sessions, including sessions announced by
    /// other processes through coordination leases.
    pub fn list_sessions(&self) -> Vec<WorkspaceSessionInfo> {
        let now = now_ms();
        let ttl = self.config().presence_ttl_ms as i64;
        let mut sessions: Vec<WorkspaceSessionInfo> = self
            .inner
            .sessions
            .iter()
            .map(|entry| {
                let mut info = entry.info.clone();
                info.active = entry.active && now.saturating_sub(info.last_seen_at) <= ttl;
                info
            })
            .collect();
        for external in self.read_session_leases() {
            if sessions
                .iter()
                .any(|known| known.session_id == external.session_id)
            {
                continue;
            }
            let mut info = external;
            info.active = info.active && now.saturating_sub(info.last_seen_at) <= ttl;
            sessions.push(info);
        }
        sessions.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        sessions
    }

    fn lease_path(&self, session_id: &str) -> std::path::PathBuf {
        let digest = crate::sha256_hex(session_id.as_bytes());
        self.inner
            .coordination_dir
            .join("sessions")
            .join(format!("{}.json", &digest[..24]))
    }

    fn write_session_lease(&self, info: &WorkspaceSessionInfo) {
        if !self.config().enabled {
            return;
        }
        let dir = self.inner.coordination_dir.join("sessions");
        if ensure_private_dir(&dir).is_err() {
            return;
        }
        if let Ok(contents) = serde_json::to_vec(info) {
            let _ = atomic_write_private(&self.lease_path(&info.session_id), &contents);
        }
    }

    fn remove_session_lease(&self, session_id: &str) {
        let _ = std::fs::remove_file(self.lease_path(session_id));
    }

    fn read_session_leases(&self) -> Vec<WorkspaceSessionInfo> {
        let dir = self.inner.coordination_dir.join("sessions");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let now = now_ms();
        let ttl = self.config().presence_ttl_ms as i64;
        let mut sessions = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Ok(contents) = std::fs::read(&path) else {
                continue;
            };
            let Ok(mut info) = serde_json::from_slice::<WorkspaceSessionInfo>(&contents) else {
                continue;
            };
            let file_age_ms = std::fs::metadata(&path)
                .ok()
                .and_then(|meta| mtime_ms(&meta))
                .map(|mtime| now.saturating_sub(mtime))
                .unwrap_or(i64::MAX);
            let lease_alive = file_age_ms <= ttl;
            info.active = info.active && lease_alive;
            if !lease_alive && file_age_ms > ttl.saturating_mul(4) {
                // Reclaim a crashed process's stale lease record.
                let _ = std::fs::remove_file(&path);
                continue;
            }
            sessions.push(info);
        }
        sessions
    }

    /// Expire presence leases for crashed processes and drop stale files.
    pub fn reclaim_stale_presence(&self) -> usize {
        let now = now_ms();
        let ttl = self.config().presence_ttl_ms as i64;
        let mut reclaimed = 0usize;
        let mut inactive = Vec::new();
        for entry in self.inner.sessions.iter() {
            if entry.active && now.saturating_sub(entry.info.last_seen_at) > ttl {
                inactive.push(entry.key().clone());
            }
        }
        for session_id in inactive {
            self.unregister_session(&session_id);
            reclaimed += 1;
        }
        reclaimed
    }
}
