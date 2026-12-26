use std::sync::Arc;

use tracing::info;

use wf_types::config::file_checkpoint::FileCheckpointConfig;

use crate::error::RuntimeResult;

pub fn init_file_checkpoint_manager(
    config: &FileCheckpointConfig,
    event_bus: Arc<wf_core::event::EventBus>,
) -> RuntimeResult<(
    Option<wf_checkpoint::FileCheckpointManager>,
    Option<tokio::task::JoinHandle<()>>,
)> {
    if !config.enabled {
        return Ok((None, None));
    }
    match wf_checkpoint::FileCheckpointManager::open_from_config(config) {
        Ok(manager) => {
            info!("File checkpoint manager initialized (layertwine Sqlite)");
            let bus = wf_checkpoint::event::CheckpointEventBus::new();
            let handle = crate::checkpoint_event_bridge::spawn(event_bus, bus.clone());
            let manager = manager.with_event_bus(bus);
            match manager.retry_pending_state_file_links() {
                Ok(0) => {}
                Ok(recovered) => {
                    info!(
                        recovered,
                        "Recovered pending state-to-file checkpoint links"
                    );
                }
                Err(err) => {
                    tracing::warn!("Failed to recover pending state-to-file links: {err}");
                }
            }
            match manager.reconcile_ref_operations() {
                Ok(report) if report == wf_checkpoint::RefReconcileReport::default() => {}
                Ok(report) => {
                    info!(
                        applied = report.applied,
                        abandoned = report.abandoned,
                        diverged = report.diverged,
                        "Reconciled interrupted ref operations"
                    );
                }
                Err(err) => {
                    tracing::warn!("Failed to reconcile ref operations: {err}");
                }
            }
            Ok((Some(manager), Some(handle)))
        }
        Err(err) => Err(crate::error::RuntimeError::Config(format!(
            "Failed to initialize file checkpoint storage: {err}"
        ))),
    }
}

fn acquire_manual_watcher_lease(root: &str) -> RuntimeResult<Option<std::fs::File>> {
    let dir = wf_checkpoint::coordination_dir_for_workspace(std::path::Path::new(root));
    let path = dir.join("manual-watch.lock");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|error| {
            crate::error::RuntimeError::Config(format!(
                "Failed to open manual watcher lease {}: {error}",
                path.display()
            ))
        })?;
    use fs4::fs_std::FileExt;
    match file.try_lock_exclusive() {
        Ok(true) => Ok(Some(file)),
        Ok(false) => Ok(None),
        Err(error) => Err(crate::error::RuntimeError::Config(format!(
            "Failed to acquire manual watcher lease {}: {error}",
            path.display()
        ))),
    }
}

const WATCHER_LEASE_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// Process-lifetime handle for the primary workspace manual watcher. When
/// another process owns the lease it retries acquisition periodically so a
/// crashed watcher owner is replaced without restarting this process.
pub struct ManualWatcherHandle {
    service: Arc<tokio::sync::Mutex<Option<wf_checkpoint::watcher::ManualChangeService>>>,
    lease: Arc<std::sync::Mutex<Option<std::fs::File>>>,
    acquisition_task: Option<tokio::task::JoinHandle<()>>,
}

impl ManualWatcherHandle {
    fn active(
        service: wf_checkpoint::watcher::ManualChangeService,
        lease: std::fs::File,
    ) -> Self {
        Self {
            service: Arc::new(tokio::sync::Mutex::new(Some(service))),
            lease: Arc::new(std::sync::Mutex::new(Some(lease))),
            acquisition_task: None,
        }
    }

    fn waiting(
        manager: wf_checkpoint::FileCheckpointManager,
        root: String,
        poll_ms: u64,
    ) -> Self {
        let service = Arc::new(tokio::sync::Mutex::new(None));
        let lease = Arc::new(std::sync::Mutex::new(None));
        let service_clone = service.clone();
        let lease_clone = lease.clone();
        let acquisition_task = tokio::runtime::Handle::try_current().ok().map(|handle| {
            handle.spawn(async move {
                loop {
                    match acquire_manual_watcher_lease(&root) {
                        Ok(Some(file)) => {
                            match wf_checkpoint::watcher::ManualChangeService::start(
                                manager.clone(),
                                root.clone(),
                                poll_ms,
                            ) {
                                Ok(started) => {
                                    *service_clone.lock().await = Some(started);
                                    *lease_clone.lock().unwrap_or_else(|p| p.into_inner()) =
                                        Some(file);
                                    info!(root = %root, "Manual file watcher took over the workspace lease");
                                    return;
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        root = %root,
                                        error = %err,
                                        "failed to start manual file watcher after acquiring lease; retrying"
                                    );
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            tracing::warn!(
                                root = %root,
                                error = ?err,
                                "manual watcher lease retry failed"
                            );
                        }
                    }
                    tokio::time::sleep(WATCHER_LEASE_RETRY_INTERVAL).await;
                }
            })
        });
        Self {
            service,
            lease,
            acquisition_task,
        }
    }

    pub async fn stop(&mut self) {
        if let Some(task) = self.acquisition_task.take() {
            task.abort();
        }
        if let Some(mut service) = self.service.lock().await.take() {
            service.stop().await;
        }
        self.lease
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
    }
}

pub fn init_manual_change_service(
    config: &FileCheckpointConfig,
    manager: Option<&wf_checkpoint::FileCheckpointManager>,
) -> RuntimeResult<Option<ManualWatcherHandle>> {
    let Some(manager) = manager else {
        return Ok(None);
    };
    let Some(root) = config.workspace_root.as_deref() else {
        return Ok(None);
    };
    if !config.enabled || !config.manual_watch {
        return Ok(None);
    }
    let poll_ms = config.manual_poll_ms.unwrap_or(2000);
    let Some(lease) = acquire_manual_watcher_lease(root)? else {
        info!(
            root = %root,
            "Manual file watcher deferred: another process holds the workspace watcher lease"
        );
        return Ok(Some(ManualWatcherHandle::waiting(
            manager.clone(),
            root.to_string(),
            poll_ms,
        )));
    };
    match wf_checkpoint::watcher::ManualChangeService::start(manager.clone(), root, poll_ms) {
        Ok(service) => {
            info!(root = %root, "Manual file watcher started");
            Ok(Some(ManualWatcherHandle::active(service, lease)))
        }
        Err(err) => Err(crate::error::RuntimeError::Config(format!(
            "Failed to start the manual file watcher: {err}"
        ))),
    }
}

pub fn init_gc_timer(
    config: &FileCheckpointConfig,
    manager: Option<&wf_checkpoint::FileCheckpointManager>,
) -> Option<tokio::task::JoinHandle<()>> {
    let interval_secs = config.gc_interval_secs?;
    if interval_secs == 0 {
        return None;
    }
    let manager = manager?.clone();
    let retention = config
        .gc_retention
        .map(|r| wf_checkpoint::gc::GcRetention {
            keep_recent_heads: r.keep_recent_heads,
        })
        .unwrap_or_default();
    let interval = std::time::Duration::from_secs(interval_secs);
    info!(interval_secs, "Periodic GC timer started");
    Some(wf_common::spawn_ticker(
        interval,
        tokio_util::sync::CancellationToken::new(),
        move || {
            let manager = manager.clone();
            async move {
                match manager.run_gc(retention) {
                    Ok(stats) => {
                        info!(
                            removed_checkpoints = stats.removed_checkpoints,
                            removed_snapshots = stats.removed_snapshots,
                            "Periodic GC completed"
                        );
                    }
                    Err(err) => {
                        tracing::warn!("Periodic GC failed: {err}");
                    }
                }
            }
        },
    ))
}

/// Assembled file-checkpoint stack produced by [`init_file_checkpoint_stack`]:
/// the layertwine-backed manager plus its background tasks, kept alive for
/// the runtime lifetime.
pub struct FileCheckpointStack {
    pub manager: Option<wf_checkpoint::FileCheckpointManager>,
    pub event_bridge_handle: Option<tokio::task::JoinHandle<()>>,
    pub manual_change_service: Option<ManualWatcherHandle>,
    pub gc_timer_handle: Option<tokio::task::JoinHandle<()>>,
}

/// Bootstrap stage: build the file-checkpoint manager (workspace root +
/// scan rules) when enabled, start the manual watcher when a workspace root
/// with manual watching is configured, and arm the periodic GC timer. The
/// manager is attached to the API context so workflow/agent executions
/// create and restore file snapshots through it and script handlers capture
/// workspace changes.
pub fn init_file_checkpoint_stack(
    config: &FileCheckpointConfig,
    event_bus: Arc<wf_core::event::EventBus>,
) -> RuntimeResult<FileCheckpointStack> {
    let (manager, event_bridge_handle) = init_file_checkpoint_manager(config, event_bus)?;
    let manual_change_service = init_manual_change_service(config, manager.as_ref())?;
    let gc_timer_handle = init_gc_timer(config, manager.as_ref());
    Ok(FileCheckpointStack {
        manager,
        event_bridge_handle,
        manual_change_service,
        gc_timer_handle,
    })
}
