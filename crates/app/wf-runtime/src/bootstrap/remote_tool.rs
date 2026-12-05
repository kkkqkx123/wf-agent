//! Remote-tool wiring for the runtime tool registry.
//!
//! Explicit `remote_*` tools register first against the live backend
//! catalogue; same-name proxy overrides apply second so shadowing order is
//! deterministic. A disabled backend is a no-op; a failing backend warns
//! and keeps the local registry intact.

use std::sync::Arc;

use tracing::{info, warn};

use wf_integration::remote_tool::{RemoteToolConfig, SharedRemoteToolClient, SshWrapperClient};

/// Build the shared backend client and register explicit tools plus the
/// optional same-name proxy. Returns the client when the backend is
/// enabled so later reconfiguration can reuse it.
pub async fn wire_remote_tools(
    tool_registry: &Arc<wf_tools::registry::ToolRegistry>,
    config: RemoteToolConfig,
) -> Result<Option<SharedRemoteToolClient>, String> {
    if !config.enabled {
        return Ok(None);
    }
    config.validate()?;
    let client: SharedRemoteToolClient = Arc::new(SshWrapperClient::new(config.clone()));
    match wf_tools::predefined::remote_tool::register_remote_tools(tool_registry, &client).await {
        Ok(registered) => {
            info!(
                "Remote tools registered: {} explicit tools from the backend catalogue",
                registered
            );
        }
        Err(error) => {
            warn!(
                error = %error,
                "remote backend catalogue unavailable; continuing with local tools only"
            );
        }
    }
    if config.proxy_enabled {
        wf_tools::predefined::remote_tool::register_remote_proxy(
            tool_registry,
            &client,
            config.proxy_remote_root.clone(),
        );
        info!(
            remote_root = ?config.proxy_remote_root,
            "Remote proxy enabled: local file and shell tools delegate to the backend"
        );
    }
    Ok(Some(client))
}
