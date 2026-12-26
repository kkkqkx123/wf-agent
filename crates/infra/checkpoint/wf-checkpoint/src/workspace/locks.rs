use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;
use wf_common::lock::lock_ok;
use wf_types::workspace_collaboration::{
    LockAction, LockHolder, LockWaiter, ResourceLockStatus, WorkspaceCoordinatorEvent,
};

use super::{command_summary, ensure_private_dir, now_ms, WorkspaceCoordinator, WAIT_POLL};

/// Errors returned by resource lock acquisition.
#[derive(Debug, Clone, thiserror::Error)]
pub enum WorkspaceLockError {
    #[error("resource lock unavailable: {0}")]
    Unavailable(String),
    #[error("resource busy after waiting {waited_ms} ms: {resources:?}")]
    Busy {
        resources: Vec<String>,
        waited_ms: u64,
        holders: Vec<LockHolder>,
    },
    #[error("resource lock wait cancelled: {resources:?}")]
    Cancelled { resources: Vec<String> },
    #[error("no resource locks requested")]
    EmptyRequest,
}

/// Request to acquire one or more resources for an execution.
#[derive(Debug, Clone)]
pub struct ResourceLockRequest {
    pub execution_id: String,
    pub session_id: String,
    /// Unique identity of the command invocation that owns the lock. Parallel
    /// tool calls in the same execution receive distinct owner ids so they
    /// serialize instead of being treated as reentrant.
    pub lock_owner_id: String,
    pub resources: Vec<String>,
    pub command_summary: String,
    pub timeout_ms: u64,
    pub cancellation: Option<CancellationToken>,
}

impl ResourceLockRequest {
    pub fn new(
        execution_id: impl Into<String>,
        session_id: impl Into<String>,
        resources: Vec<String>,
        command_summary: impl Into<String>,
        timeout_ms: u64,
    ) -> Self {
        let execution_id = execution_id.into();
        Self {
            lock_owner_id: execution_id.clone(),
            execution_id,
            session_id: session_id.into(),
            resources,
            command_summary: command_summary.into(),
            timeout_ms,
            cancellation: None,
        }
    }

    pub fn with_lock_owner(mut self, lock_owner_id: impl Into<String>) -> Self {
        self.lock_owner_id = lock_owner_id.into();
        self
    }

    pub fn with_cancellation(mut self, cancellation: Option<CancellationToken>) -> Self {
        self.cancellation = cancellation;
        self
    }
}

/// Result of explicitly finishing a lock guard.
#[derive(Debug, Clone)]
pub struct LockFinish {
    pub resources: Vec<String>,
    pub waited_ms: u64,
    pub held_ms: u64,
    pub stale_changes: Vec<wf_types::workspace_collaboration::WorkspaceChangeSummary>,
}

#[derive(Debug)]
struct HolderEntry {
    lock_owner_id: String,
    execution_id: String,
    session_id: String,
    acquired_at: i64,
    command_summary: String,
    count: u32,
}

#[derive(Debug, Clone)]
struct WaiterEntry {
    seq: u64,
    lock_owner_id: String,
    execution_id: String,
    session_id: String,
    resources: Vec<String>,
    since: i64,
    command_summary: String,
}

#[derive(Debug)]
struct FileHandleEntry {
    file: std::fs::File,
}

#[derive(Default)]
pub(crate) struct LockTable {
    holders: HashMap<String, Vec<HolderEntry>>,
    waiters: Vec<WaiterEntry>,
    file_handles: HashMap<(String, String), FileHandleEntry>,
    next_waiter_seq: u64,
}

/// Guard representing held resource locks. Dropping releases them; call
/// [`ResourceLockGuard::finish`] to also learn about changes that landed while
/// the command ran.
pub struct ResourceLockGuard {
    coordinator: Option<WorkspaceCoordinator>,
    lock_owner_id: String,
    execution_id: String,
    session_id: String,
    resources: Vec<String>,
    epoch_at_acquire: u64,
    acquired_at: Instant,
    waited_ms: u64,
    finished: bool,
}

impl std::fmt::Debug for ResourceLockGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResourceLockGuard")
            .field("execution_id", &self.execution_id)
            .field("session_id", &self.session_id)
            .field("resources", &self.resources)
            .finish()
    }
}

impl ResourceLockGuard {
    pub fn resources(&self) -> &[String] {
        &self.resources
    }

    pub fn waited_ms(&self) -> u64 {
        self.waited_ms
    }

    /// Finish the lock lifetime, releasing resources and returning changes
    /// that happened after acquisition (potential stale build inputs).
    pub fn finish(mut self) -> LockFinish {
        let held_ms = self.acquired_at.elapsed().as_millis() as u64;
        let stale_changes = self
            .coordinator
            .as_ref()
            .map(|coordinator| {
                coordinator
                    .recent_changes_since(self.epoch_at_acquire)
                    .into_iter()
                    .filter(|change| {
                        change.execution_id.as_deref() != Some(self.execution_id.as_str())
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        self.release_now();
        LockFinish {
            resources: std::mem::take(&mut self.resources),
            waited_ms: self.waited_ms,
            held_ms,
            stale_changes,
        }
    }

    fn release_now(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        if let Some(coordinator) = &self.coordinator {
            if !self.resources.is_empty() {
                coordinator.release_locks(
                    &self.lock_owner_id,
                    &self.execution_id,
                    &self.session_id,
                    &self.resources,
                );
            }
        }
    }
}

impl Drop for ResourceLockGuard {
    fn drop(&mut self) {
        self.release_now();
    }
}

impl WorkspaceCoordinator {
    fn lock_file_path(&self, resource: &str) -> PathBuf {
        let digest = crate::sha256_hex(resource.as_bytes());
        self.inner
            .coordination_dir
            .join("locks")
            .join(format!("{}.lock", &digest[..24]))
    }

    fn emit_lock_event(
        &self,
        action: LockAction,
        resources: Vec<String>,
        session_id: &str,
        execution_id: &str,
        holder: Option<LockHolder>,
        waited_ms: Option<u64>,
    ) {
        self.emit(WorkspaceCoordinatorEvent::LockChanged {
            workspace_root: self.inner.root.to_string_lossy().into_owned(),
            action,
            resources,
            session_id: session_id.to_string(),
            execution_id: execution_id.to_string(),
            holder,
            waited_ms,
        });
    }

    fn normalized_lock_resources(
        &self,
        resources: &[String],
    ) -> Result<Vec<String>, WorkspaceLockError> {
        let mut unique = BTreeSet::new();
        for resource in resources {
            let trimmed = resource.trim();
            if trimmed.is_empty() {
                return Err(WorkspaceLockError::Unavailable(
                    "resource name must not be empty".to_string(),
                ));
            }
            if trimmed.len() > 128
                || !trimmed.chars().all(|c| {
                    c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' || c == ':'
                })
            {
                return Err(WorkspaceLockError::Unavailable(format!(
                    "invalid resource name '{trimmed}'"
                )));
            }
            unique.insert(trimmed.to_string());
        }
        Ok(unique.into_iter().collect())
    }

    fn register_waiter_locked(
        &self,
        table: &mut LockTable,
        request: &ResourceLockRequest,
        resources: &[String],
    ) -> bool {
        if table.waiters.iter().any(|waiter| {
            waiter.lock_owner_id == request.lock_owner_id && waiter.resources == resources
        }) {
            return false;
        }
        table.next_waiter_seq += 1;
        let seq = table.next_waiter_seq;
        table.waiters.push(WaiterEntry {
            seq,
            lock_owner_id: request.lock_owner_id.clone(),
            execution_id: request.execution_id.clone(),
            session_id: request.session_id.clone(),
            resources: resources.to_vec(),
            since: now_ms(),
            command_summary: request.command_summary.clone(),
        });
        true
    }

    fn remove_waiter_locked(&self, table: &mut LockTable, lock_owner_id: &str) {
        table
            .waiters
            .retain(|waiter| waiter.lock_owner_id != lock_owner_id);
    }

    /// Queue fairness: a waiter with an earlier sequence blocks later
    /// requesters on any resource it waits for. Reentrant owners bypass the
    /// queue because they already hold the resource.
    fn blocked_by_waiter_locked(
        &self,
        table: &LockTable,
        lock_owner_id: &str,
        resources: &[String],
    ) -> bool {
        for resource in resources {
            if let Some(first) = table
                .waiters
                .iter()
                .filter(|waiter| waiter.resources.iter().any(|item| item == resource))
                .min_by_key(|waiter| waiter.seq)
            {
                if first.lock_owner_id != lock_owner_id {
                    return true;
                }
            }
        }
        false
    }

    fn try_acquire_once(
        &self,
        request: &ResourceLockRequest,
        resources: &[String],
    ) -> Result<Option<ResourceLockGuard>, WorkspaceLockError> {
        let now = now_ms();
        let mut table = lock_ok(self.inner.lock_table.lock());
        // Check in-process availability.
        let mut busy = false;
        for resource in resources {
            if let Some(entries) = table.holders.get(resource) {
                if entries
                    .iter()
                    .any(|entry| entry.lock_owner_id != request.lock_owner_id)
                {
                    busy = true;
                    break;
                }
            }
        }
        if !busy && self.blocked_by_waiter_locked(&table, &request.lock_owner_id, resources) {
            busy = true;
        }
        if busy {
            if self.register_waiter_locked(&mut table, request, resources) {
                let waiter = LockWaiter {
                    resource: resources.first().cloned().unwrap_or_default(),
                    session_id: request.session_id.clone(),
                    execution_id: request.execution_id.clone(),
                    since: now,
                    command_summary: request.command_summary.clone(),
                };
                drop(table);
                self.emit_lock_event(
                    LockAction::Waiting,
                    resources.to_vec(),
                    &request.session_id,
                    &request.execution_id,
                    Some(LockHolder {
                        resource: waiter.resource,
                        session_id: waiter.session_id,
                        execution_id: waiter.execution_id,
                        acquired_at: waiter.since,
                        command_summary: waiter.command_summary,
                        reentrant: 0,
                    }),
                    None,
                );
            }
            return Ok(None);
        }
        // Resources already held by this command invocation are reentrant.
        let new_resources: Vec<String> = resources
            .iter()
            .filter(|resource| {
                !table.holders.get(*resource).is_some_and(|entries| {
                    entries
                        .iter()
                        .any(|entry| entry.lock_owner_id == request.lock_owner_id)
                })
            })
            .cloned()
            .collect();
        // Release the table lock while performing OS file-lock syscalls, but
        // re-check afterwards to avoid racing another acquisition.
        drop(table);
        let mut acquired_files: Vec<(String, FileHandleEntry)> = Vec::new();
        for resource in &new_resources {
            match self.try_lock_file(resource, request) {
                Ok(Some(handle)) => acquired_files.push((resource.clone(), handle)),
                Ok(None) => {
                    // Roll back OS locks already taken.
                    for (_, handle) in acquired_files {
                        release_file_handle(&handle);
                    }
                    let mut table = lock_ok(self.inner.lock_table.lock());
                    if self.register_waiter_locked(&mut table, request, resources) {
                        drop(table);
                        self.emit_lock_event(
                            LockAction::Waiting,
                            resources.to_vec(),
                            &request.session_id,
                            &request.execution_id,
                            None,
                            None,
                        );
                    }
                    return Ok(None);
                }
                Err(err) => {
                    for (_, handle) in acquired_files {
                        release_file_handle(&handle);
                    }
                    return Err(err);
                }
            }
        }
        let mut table = lock_ok(self.inner.lock_table.lock());
        // Re-check in-process availability after dropping the lock.
        for resource in resources {
            if let Some(entries) = table.holders.get(resource) {
                if entries
                    .iter()
                    .any(|entry| entry.lock_owner_id != request.lock_owner_id)
                {
                    for (_, handle) in acquired_files {
                        release_file_handle(&handle);
                    }
                    return Ok(None);
                }
            }
        }
        let reentrant_before = resources
            .iter()
            .filter(|resource| {
                table.holders.get(*resource).is_some_and(|entries| {
                    entries
                        .iter()
                        .any(|entry| entry.lock_owner_id == request.lock_owner_id)
                })
            })
            .count();
        for resource in resources {
            let entries = table.holders.entry(resource.clone()).or_default();
            if let Some(existing) = entries
                .iter_mut()
                .find(|entry| entry.lock_owner_id == request.lock_owner_id)
            {
                existing.count += 1;
                existing.acquired_at = now;
                existing.command_summary = request.command_summary.clone();
            } else {
                entries.push(HolderEntry {
                    lock_owner_id: request.lock_owner_id.clone(),
                    execution_id: request.execution_id.clone(),
                    session_id: request.session_id.clone(),
                    acquired_at: now,
                    command_summary: request.command_summary.clone(),
                    count: 1,
                });
            }
        }
        for (resource, handle) in acquired_files {
            table
                .file_handles
                .insert((request.lock_owner_id.clone(), resource), handle);
        }
        self.remove_waiter_locked(&mut table, &request.lock_owner_id);
        let first_holder = resources.first().and_then(|resource| {
            table.holders.get(resource).and_then(|entries| {
                entries
                    .iter()
                    .find(|entry| entry.lock_owner_id == request.lock_owner_id)
            })
        });
        let holder = first_holder.map(|entry| LockHolder {
            resource: resources.first().cloned().unwrap_or_default(),
            session_id: entry.session_id.clone(),
            execution_id: entry.execution_id.clone(),
            acquired_at: entry.acquired_at,
            command_summary: entry.command_summary.clone(),
            reentrant: entry.count.saturating_sub(1),
        });
        drop(table);
        if reentrant_before == 0 || reentrant_before < resources.len() {
            self.emit_lock_event(
                LockAction::Acquired,
                resources.to_vec(),
                &request.session_id,
                &request.execution_id,
                holder,
                None,
            );
        }
        Ok(Some(ResourceLockGuard {
            coordinator: Some(self.clone()),
            lock_owner_id: request.lock_owner_id.clone(),
            execution_id: request.execution_id.clone(),
            session_id: request.session_id.clone(),
            resources: resources.to_vec(),
            epoch_at_acquire: self.current_epoch(),
            acquired_at: Instant::now(),
            waited_ms: 0,
            finished: false,
        }))
    }

    fn try_lock_file(
        &self,
        resource: &str,
        request: &ResourceLockRequest,
    ) -> Result<Option<FileHandleEntry>, WorkspaceLockError> {
        use fs4::fs_std::FileExt;
        let lock_dir = self.inner.coordination_dir.join("locks");
        ensure_private_dir(&lock_dir).map_err(|err| {
            WorkspaceLockError::Unavailable(format!(
                "cannot create lock directory {}: {err}",
                lock_dir.display()
            ))
        })?;
        let path = self.lock_file_path(resource);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|err| {
                WorkspaceLockError::Unavailable(format!(
                    "cannot open lock file {}: {err}",
                    path.display()
                ))
            })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
        }
        let locked = file.try_lock_exclusive().map_err(|err| {
            WorkspaceLockError::Unavailable(format!("cannot lock {}: {err}", path.display()))
        })?;
        if !locked {
            return Ok(None);
        }
        let metadata = LockHolder {
            resource: resource.to_string(),
            session_id: request.session_id.clone(),
            execution_id: request.execution_id.clone(),
            acquired_at: now_ms(),
            command_summary: command_summary(&request.command_summary),
            reentrant: 0,
        };
        if let Ok(bytes) = serde_json::to_vec(&metadata) {
            use std::io::{Seek, SeekFrom, Write};
            let mut file_ref = &file;
            let _ = file_ref.set_len(0);
            let _ = file_ref.seek(SeekFrom::Start(0));
            let _ = file_ref.write_all(&bytes);
            let _ = file_ref.flush();
        }
        Ok(Some(FileHandleEntry { file }))
    }

    pub(crate) fn release_locks(
        &self,
        lock_owner_id: &str,
        execution_id: &str,
        session_id: &str,
        resources: &[String],
    ) {
        let mut table = lock_ok(self.inner.lock_table.lock());
        let mut released = Vec::new();
        for resource in resources {
            let mut remove_handle = false;
            if let Some(entries) = table.holders.get_mut(resource) {
                if let Some(index) = entries
                    .iter()
                    .position(|entry| entry.lock_owner_id == lock_owner_id)
                {
                    if entries[index].count > 1 {
                        entries[index].count -= 1;
                    } else {
                        entries.remove(index);
                        remove_handle = true;
                    }
                }
                if entries.is_empty() {
                    table.holders.remove(resource);
                }
            }
            if remove_handle {
                if let Some(handle) = table
                    .file_handles
                    .remove(&(lock_owner_id.to_string(), resource.clone()))
                {
                    release_file_handle(&handle);
                }
                released.push(resource.clone());
            }
        }
        drop(table);
        if !released.is_empty() {
            self.emit_lock_event(
                LockAction::Released,
                released,
                session_id,
                execution_id,
                None,
                None,
            );
        }
    }

    /// Asynchronous acquisition with deadline and optional cancellation.
    pub async fn acquire_resources(
        &self,
        request: ResourceLockRequest,
    ) -> Result<ResourceLockGuard, WorkspaceLockError> {
        let started = Instant::now();
        let resources = self.normalized_lock_resources(&request.resources)?;
        if resources.is_empty() {
            return Err(WorkspaceLockError::EmptyRequest);
        }
        let mut request = request;
        request.command_summary = command_summary(&request.command_summary);
        if !self.config().enabled {
            return Ok(ResourceLockGuard {
                coordinator: Some(self.clone()),
                lock_owner_id: request.lock_owner_id,
                execution_id: request.execution_id,
                session_id: request.session_id,
                resources: Vec::new(),
                epoch_at_acquire: self.current_epoch(),
                acquired_at: Instant::now(),
                waited_ms: 0,
                finished: false,
            });
        }
        request.resources = resources.clone();
        let deadline = started + Duration::from_millis(request.timeout_ms);
        loop {
            if let Some(mut guard) = self.try_acquire_once(&request, &resources)? {
                guard.waited_ms = started.elapsed().as_millis() as u64;
                return Ok(guard);
            }
            if let Some(cancellation) = &request.cancellation {
                if cancellation.is_cancelled() {
                    self.cancel_wait(&request, &resources, started);
                    return Err(WorkspaceLockError::Cancelled { resources });
                }
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(self.timeout_wait(&request, &resources, started));
            }
            let remaining = deadline.saturating_duration_since(now);
            let sleep_for = remaining.min(WAIT_POLL);
            if let Some(cancellation) = &request.cancellation {
                tokio::select! {
                    _ = tokio::time::sleep(sleep_for) => {}
                    _ = cancellation.cancelled() => {
                        self.cancel_wait(&request, &resources, started);
                        return Err(WorkspaceLockError::Cancelled { resources });
                    }
                }
            } else {
                tokio::time::sleep(sleep_for).await;
            }
        }
    }

    /// Blocking variant used by synchronous stateful handlers.
    pub fn acquire_resources_blocking(
        &self,
        request: ResourceLockRequest,
    ) -> Result<ResourceLockGuard, WorkspaceLockError> {
        let started = Instant::now();
        let resources = self.normalized_lock_resources(&request.resources)?;
        if resources.is_empty() {
            return Err(WorkspaceLockError::EmptyRequest);
        }
        let mut request = request;
        request.command_summary = command_summary(&request.command_summary);
        if !self.config().enabled {
            return Ok(ResourceLockGuard {
                coordinator: Some(self.clone()),
                lock_owner_id: request.lock_owner_id,
                execution_id: request.execution_id,
                session_id: request.session_id,
                resources: Vec::new(),
                epoch_at_acquire: self.current_epoch(),
                acquired_at: Instant::now(),
                waited_ms: 0,
                finished: false,
            });
        }
        request.resources = resources.clone();
        let deadline = started + Duration::from_millis(request.timeout_ms);
        loop {
            if let Some(mut guard) = self.try_acquire_once(&request, &resources)? {
                guard.waited_ms = started.elapsed().as_millis() as u64;
                return Ok(guard);
            }
            if let Some(cancellation) = &request.cancellation {
                if cancellation.is_cancelled() {
                    self.cancel_wait(&request, &resources, started);
                    return Err(WorkspaceLockError::Cancelled { resources });
                }
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(self.timeout_wait(&request, &resources, started));
            }
            let remaining = deadline.saturating_duration_since(now);
            std::thread::sleep(remaining.min(WAIT_POLL));
        }
    }

    fn cancel_wait(&self, request: &ResourceLockRequest, resources: &[String], started: Instant) {
        {
            let mut table = lock_ok(self.inner.lock_table.lock());
            self.remove_waiter_locked(&mut table, &request.lock_owner_id);
        }
        self.emit_lock_event(
            LockAction::Cancelled,
            resources.to_vec(),
            &request.session_id,
            &request.execution_id,
            None,
            Some(started.elapsed().as_millis() as u64),
        );
    }

    fn timeout_wait(
        &self,
        request: &ResourceLockRequest,
        resources: &[String],
        started: Instant,
    ) -> WorkspaceLockError {
        let waited_ms = started.elapsed().as_millis() as u64;
        let holders = {
            let mut table = lock_ok(self.inner.lock_table.lock());
            self.remove_waiter_locked(&mut table, &request.lock_owner_id);
            let mut holders = Vec::new();
            for resource in resources {
                if let Some(entries) = table.holders.get(resource) {
                    for entry in entries {
                        holders.push(LockHolder {
                            resource: resource.clone(),
                            session_id: entry.session_id.clone(),
                            execution_id: entry.execution_id.clone(),
                            acquired_at: entry.acquired_at,
                            command_summary: entry.command_summary.clone(),
                            reentrant: entry.count.saturating_sub(1),
                        });
                    }
                }
            }
            holders
        };
        let external_holders = self.external_lock_holders(resources);
        let mut all_holders = holders;
        for holder in external_holders {
            if !all_holders.iter().any(|known| {
                known.resource == holder.resource && known.execution_id == holder.execution_id
            }) {
                all_holders.push(holder);
            }
        }
        self.emit_lock_event(
            LockAction::TimedOut,
            resources.to_vec(),
            &request.session_id,
            &request.execution_id,
            all_holders.first().cloned(),
            Some(waited_ms),
        );
        WorkspaceLockError::Busy {
            resources: resources.to_vec(),
            waited_ms,
            holders: all_holders,
        }
    }

    fn external_lock_holders(&self, resources: &[String]) -> Vec<LockHolder> {
        let mut holders = Vec::new();
        for resource in resources {
            let path = self.lock_file_path(resource);
            let Ok(file) = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
            else {
                continue;
            };
            // The OS file lock is the source of truth. If we can take the
            // exclusive lock here, the file content is stale metadata left by
            // a crashed process: clear it and do not report a phantom holder.
            use fs4::fs_std::FileExt;
            match file.try_lock_exclusive() {
                Ok(true) => {
                    let _ = file.set_len(0);
                    let _ = FileExt::unlock(&file);
                    continue;
                }
                Ok(false) => {}
                Err(_) => {}
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if bytes.is_empty() {
                continue;
            }
            if let Ok(holder) = serde_json::from_slice::<LockHolder>(&bytes) {
                holders.push(holder);
            } else {
                holders.push(LockHolder {
                    resource: resource.clone(),
                    session_id: "external".to_string(),
                    execution_id: "external-process".to_string(),
                    acquired_at: now_ms(),
                    command_summary: "held by another process".to_string(),
                    reentrant: 0,
                });
            }
        }
        holders
    }

    /// Snapshot of all known resource locks (holders and waiters).
    pub fn list_locks(&self) -> Vec<ResourceLockStatus> {
        let table = lock_ok(self.inner.lock_table.lock());
        let mut resources = BTreeSet::new();
        for resource in table.holders.keys() {
            resources.insert(resource.clone());
        }
        for waiter in &table.waiters {
            for resource in &waiter.resources {
                resources.insert(resource.clone());
            }
        }
        let mut statuses = Vec::new();
        for resource in resources {
            let mut holders: Vec<LockHolder> = table
                .holders
                .get(&resource)
                .map(|entries| {
                    entries
                        .iter()
                        .map(|entry| LockHolder {
                            resource: resource.clone(),
                            session_id: entry.session_id.clone(),
                            execution_id: entry.execution_id.clone(),
                            acquired_at: entry.acquired_at,
                            command_summary: entry.command_summary.clone(),
                            reentrant: entry.count.saturating_sub(1),
                        })
                        .collect()
                })
                .unwrap_or_default();
            for external in self.external_lock_holders(std::slice::from_ref(&resource)) {
                if !holders.iter().any(|known| {
                    known.resource == external.resource
                        && known.execution_id == external.execution_id
                }) {
                    holders.push(external);
                }
            }
            let waiters: Vec<LockWaiter> = table
                .waiters
                .iter()
                .filter(|waiter| waiter.resources.iter().any(|item| item == &resource))
                .map(|waiter| LockWaiter {
                    resource: resource.clone(),
                    session_id: waiter.session_id.clone(),
                    execution_id: waiter.execution_id.clone(),
                    since: waiter.since,
                    command_summary: waiter.command_summary.clone(),
                })
                .collect();
            statuses.push(ResourceLockStatus {
                workspace_root: self.inner.root.to_string_lossy().into_owned(),
                resource,
                holders,
                waiters,
            });
        }
        statuses
    }

    pub fn lock_status(&self, resource: &str) -> Option<ResourceLockStatus> {
        self.list_locks()
            .into_iter()
            .find(|status| status.resource == resource)
    }

    /// Wait until the first non-broadcast coordinator event arrives, ignoring
    /// lagged markers. Helper for SSE/api bridges and tests.
    pub async fn next_event(
        receiver: &mut tokio::sync::broadcast::Receiver<WorkspaceCoordinatorEvent>,
    ) -> Option<WorkspaceCoordinatorEvent> {
        loop {
            match receiver.recv().await {
                Ok(event) => return Some(event),
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return None,
            }
        }
    }
}

fn release_file_handle(handle: &FileHandleEntry) {
    use fs4::fs_std::FileExt;
    let _ = handle.file.set_len(0);
    let _ = FileExt::unlock(&handle.file);
}
