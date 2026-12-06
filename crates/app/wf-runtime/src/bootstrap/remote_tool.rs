//! Remote-tool wiring for the runtime tool registry.
//!
//! Explicit `remote_*` tools register first against the live backend
//! catalogue; same-name proxy overrides apply second so shadowing order is
//! deterministic. A disabled backend is a no-op; a failing backend warns
//! and keeps the local registry intact. Proxy mode requires a remote root
//! and honors the per-tool opt-out list; a catalogue refresh interval
//! enables background refresh without blocking startup.

use std::sync::Arc;

use tracing::{info, warn};

use wf_integration::component::{probe_binary_version, version_matches};
use wf_integration::remote_tool::{RemoteToolConfig, SharedRemoteToolClient, SshWrapperClient};

/// Build the shared backend client and register explicit tools plus the
/// optional same-name proxy. Returns the client when the backend is
/// enabled so later reconfiguration can reuse it.
///
/// The executable is resolved through the component store first. A missing
/// component or a version that disagrees with the pinned one keeps the local
/// registry intact: remote tools are an addition, never a boot requirement.
pub async fn wire_remote_tools(
    tool_registry: &Arc<wf_tools::registry::ToolRegistry>,
    config: RemoteToolConfig,
) -> Result<Option<SharedRemoteToolClient>, String> {
    if !config.enabled {
        return Ok(None);
    }
    config.validate()?;
    let mut config = config;
    match super::component::resolve_for(config.component_request()).await {
        Ok(resolved) => {
            if let Some(expected) = resolved.requested_version.as_deref() {
                match probe_binary_version(&resolved.path).await {
                    Ok(actual) if version_matches(expected, &actual) => {
                        info!(
                            component = %resolved.id,
                            expected,
                            actual,
                            "Remote-tool binary version confirmed"
                        );
                    }
                    Ok(actual) => {
                        warn!(
                            component = %resolved.id,
                            expected,
                            actual,
                            "Remote-tool binary version does not match the pinned version; \
                             continuing with local tools only"
                        );
                        return Ok(None);
                    }
                    Err(error) => {
                        warn!(
                            component = %resolved.id,
                            error = %error,
                            "Remote-tool binary version could not be probed; continuing with local \
                             tools only"
                        );
                        return Ok(None);
                    }
                }
            }
            config.binary = resolved.path.to_string_lossy().into_owned();
        }
        Err(error) => {
            warn!(
                error = %error,
                "Remote-tool component unavailable; continuing with local tools only"
            );
            return Ok(None);
        }
    }
    let refresh_secs = config.refresh_interval_secs;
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
            &config.proxy_except,
        );
        info!(
            remote_root = ?config.proxy_remote_root,
            except = ?config.proxy_except,
            "Remote proxy enabled: local file and shell tools delegate to the backend"
        );
    }
    if let Some(secs) = refresh_secs.filter(|secs| *secs > 0) {
        let registry = Arc::clone(tool_registry);
        let refresh_client = Arc::clone(&client);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(secs));
            loop {
                interval.tick().await;
                match wf_tools::predefined::remote_tool::register_remote_tools(
                    &registry,
                    &refresh_client,
                )
                .await
                {
                    Ok(registered) => {
                        info!(
                            "Remote tools refreshed: {} explicit tools in the backend catalogue",
                            registered
                        );
                    }
                    Err(error) => {
                        warn!(
                            error = %error,
                            "remote backend catalogue refresh failed; keeping previous tools"
                        );
                    }
                }
            }
        });
    }
    Ok(Some(client))
}
