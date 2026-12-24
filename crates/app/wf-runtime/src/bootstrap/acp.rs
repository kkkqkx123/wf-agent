//! ACP external-agent bootstrap: load merged settings and register every
//! configured agent with the shared connection manager. Lazy entries stay
//! disconnected until first use; eager/keep-alive entries connect during
//! registration (the manager owns that policy).

use std::sync::Arc;

use super::config::AcpRuntimeConfig;

pub async fn init_acp(config: &AcpRuntimeConfig) -> Option<Arc<wf_acp::AcpConnectionManager>> {
    if config.settings_dir.is_none() && config.project_root.is_none() {
        return None;
    }
    let settings = wf_config::acp::try_load_and_merge_acp_settings(
        config.settings_dir.as_deref(),
        config.project_root.as_deref(),
    );
    // The manager exists whenever a settings source is configured, even
    // with zero entries yet: the management surface creates the first
    // entry through it instead of requiring a restart with a hand-made
    // file.
    let manager = Arc::new(wf_acp::AcpConnectionManager::new());
    manager.register_settings(&settings).await;
    manager.start_idle_sweeper();
    Some(manager)
}
