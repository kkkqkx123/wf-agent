//! LSP manager bootstrap: hand the global settings directory, the\n//! shared event bus and the session budget to the pooled session\n//! manager, and drive its idle reaper. Sessions themselves spawn\n//! lazily on first use from `wf-api` (per trusted workspace request);\n//! bootstrap only records shared configuration and starts the\n//! periodic sweep task whose handle the runtime keeps for shutdown.

use std::sync::Arc;
use std::time::Duration;

use tracing::info;

use super::config::LspRuntimeConfig;

/// Default idle horizon when the config leaves it unset (15 minutes).
pub const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 900;
/// Default global live-session budget when unset.
pub const DEFAULT_MAX_SESSIONS: usize = 32;
/// Reaper cadence: one sweep per minute, independent of the horizon.
const REAPER_INTERVAL: Duration = Duration::from_secs(60);

pub fn init_lsp(
    config: &LspRuntimeConfig,
    event_bus: Arc<wf_core::EventBus>,
) -> Option<tokio::task::JoinHandle<()>> {
    let manager = wf_api::lsp::global_manager();
    if config.settings_dir.is_some() {
        manager.set_settings_dir(config.settings_dir.clone());
    }
    manager.set_event_bus(Some(event_bus));
    manager.set_max_sessions(config.max_sessions.unwrap_or(DEFAULT_MAX_SESSIONS));

    let idle_secs = config
        .idle_timeout_secs
        .unwrap_or(DEFAULT_IDLE_TIMEOUT_SECS);
    if idle_secs == 0 {
        info!("LSP idle reaper disabled by configuration");
        return None;
    }
    let idle = Duration::from_secs(idle_secs);
    let handle = tokio::spawn(async move {
        let mut tick = tokio::time::interval(REAPER_INTERVAL);
        tick.tick().await;
        loop {
            tick.tick().await;
            let reaped = wf_api::lsp::global_manager().sweep_idle(idle).await;
            if reaped > 0 {
                info!(reaped, "LSP idle reaper stopped idle sessions");
            }
        }
    });
    info!(idle_timeout_secs = idle_secs, "LSP idle reaper started");
    Some(handle)
}
