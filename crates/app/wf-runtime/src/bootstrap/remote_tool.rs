//! Remote-tool wiring for the runtime tool registry.
//!
//! Single entry dispatches on the configured transport: explicit `remote_*`
//! tools register first against the live backend catalogue; same-name proxy
//! overrides apply second so shadowing order is deterministic. Explicit
//! tools follow the configured transport (short subprocess or resident MCP
//! service); the HTTP MCP transport connects by URL and needs no local
//! binary, while subprocess paths resolve it once through the component
//! store. Proxy stays on the short subprocess path and the split is
//! reported in the startup logs when both are active. A disabled backend is
//! a no-op; a failing backend warns and keeps the local registry intact.
//! Proxy mode requires a remote root and honors the per-tool opt-out list;
//! a catalogue refresh interval enables background refresh for either
//! explicit transport without blocking startup. Remote service placement
//! and tool routing are orthogonal layers and may stack.

use std::sync::Arc;

use tracing::{info, warn};

use wf_integration::component::{probe_binary_version, version_matches};
use wf_integration::remote_tool::{
    RemoteToolConfig, RemoteToolMcpConfig, RemoteToolMcpTransport, RemoteToolSpec,
    SharedRemoteToolClient, SharedRemoteToolReadiness, SshWrapperClient,
};
use wf_types::tool::mcp_connection::{McpServerConfig, McpStdioConfig};

/// Build the shared backend client and register explicit tools plus the
/// optional same-name proxy. Single entry: explicit transport follows the
/// configured backend while proxy stays on the short subprocess path.
/// Returns the CLI client when one was created so later reconfiguration can
/// reuse it; the MCP path keeps its manager alive through the registered
/// handlers and the background refresh task, and returns no CLI client
/// unless proxy mode also needs one.
///
/// The executable is resolved through the component store first. A missing
/// component or a version that disagrees with the pinned one keeps the local
/// registry intact: remote tools are an addition, never a boot requirement.
/// Every decision point publishes into `readiness` so the diagnostics surface
/// reports the same call the bootstrap made, without a second probe.
pub async fn wire_remote_tools(
    tool_registry: &Arc<wf_tools::registry::ToolRegistry>,
    config: RemoteToolConfig,
    readiness: &SharedRemoteToolReadiness,
) -> Result<Option<SharedRemoteToolClient>, String> {
    if !config.enabled {
        *readiness.write().await = wf_integration::RemoteToolReadiness::disabled();
        return Ok(None);
    }
    if let Err(error) = config.validate() {
        *readiness.write().await =
            wf_integration::RemoteToolReadiness::failed("none", format!("Config: {error}"));
        return Err(error);
    }
    let mut config = config;
    let http_mcp = is_streamable_http(&config);
    if binary_required(&config) {
        match resolve_binary(&config, readiness).await? {
            Some(path) => config.binary = path,
            None if http_mcp => {
                warn!(
                    "remote proxy needs the backend binary but the component is unavailable; \
                     proxy stays local while explicit tools use the HTTP MCP transport"
                );
                config.proxy_enabled = false;
            }
            None => return Ok(None),
        }
    }
    let refresh_secs = config.refresh_interval_secs;
    let mcp_on = mcp_enabled(&config);
    // One transport label for the whole wiring: explicit transport plus
    // proxy path, so the diagnostics row reads like the startup log.
    let transport: &str = if mcp_on {
        if is_streamable_http(&config) {
            "mcp-http"
        } else {
            "mcp-stdio"
        }
    } else {
        "subprocess"
    };
    let mut cli_client: Option<SharedRemoteToolClient> = None;
    let mut mcp_backend: Option<wf_tools::predefined::remote_tool::McpRemoteBackend> = None;
    let mut catalogue_specs: Option<Vec<RemoteToolSpec>> = None;
    if mcp_on {
        match wire_explicit_via_mcp(&config).await {
            Ok(backend) => {
                let specs = backend.list_specs();
                if specs.is_empty() {
                    warn!("remote MCP backend returned no tools; continuing with local tools only");
                }
                let registered =
                    wf_tools::predefined::remote_tool::register_remote_tools_from_mcp_specs(
                        tool_registry,
                        &backend,
                        &specs,
                    );
                info!(
                    server = %backend.server(),
                    registered,
                    "Remote tools registered over MCP: explicit tools from the backend catalogue",
                );
                *readiness.write().await =
                    wf_integration::RemoteToolReadiness::ready(transport, registered);
                catalogue_specs = Some(specs);
                mcp_backend = Some(backend);
            }
            Err(error) => {
                warn!(
                    error = %error,
                    "remote MCP backend unavailable; continuing with local tools only"
                );
                *readiness.write().await =
                    wf_integration::RemoteToolReadiness::failed(transport, &error);
            }
        }
    } else {
        let client: SharedRemoteToolClient = Arc::new(SshWrapperClient::new(config.clone()));
        match client.list_tools().await {
            Ok(specs) => {
                let registered =
                    wf_tools::predefined::remote_tool::register_remote_tools_from_specs(
                        tool_registry,
                        &client,
                        &specs,
                    );
                info!(
                    "Remote tools registered: {} explicit tools from the backend catalogue \
                     over the short subprocess path",
                    registered
                );
                *readiness.write().await =
                    wf_integration::RemoteToolReadiness::ready(transport, registered);
                catalogue_specs = Some(specs);
            }
            Err(error) => {
                warn!(
                    error = %error,
                    "remote backend catalogue unavailable; continuing with local tools only"
                );
                *readiness.write().await =
                    wf_integration::RemoteToolReadiness::failed(transport, error.to_string());
            }
        }
        cli_client = Some(client);
    }
    if config.proxy_enabled {
        let client = match cli_client.clone() {
            Some(client) => client,
            None => {
                let created: SharedRemoteToolClient =
                    Arc::new(SshWrapperClient::new(config.clone()));
                if mcp_on {
                    warn!(
                        "remote proxy over MCP is not served by the MCP transport; proxy handlers use \
                         the short subprocess path while explicit tools use MCP"
                    );
                }
                cli_client = Some(created.clone());
                created
            }
        };
        wf_tools::predefined::remote_tool::sync_remote_proxy(
            tool_registry,
            &client,
            config.proxy_remote_root.clone(),
            &config.proxy_except,
        );
        info!(
            remote_root = ?config.proxy_remote_root,
            except = ?config.proxy_except,
            "Remote proxy enabled: local file and shell tools delegate to the backend over the \
             short subprocess path"
        );
        if let Some(specs) = catalogue_specs.as_deref() {
            for mismatch in
                wf_tools::predefined::remote_tool::proxy_risk_mismatches(tool_registry, specs)
            {
                warn!(
                    local_tool = %mismatch.local_tool,
                    backend_tool = %mismatch.backend_tool,
                    local_risk = ?mismatch.local_risk,
                    backend_risk = ?mismatch.backend_risk,
                    "remote proxy risk drift: approval sees the local risk while the backend reports \
                     a different level; the backend policy still applies on the remote host"
                );
            }
        }
    }
    if let Some(secs) = refresh_secs.filter(|secs| *secs > 0) {
        let registry = Arc::clone(tool_registry);
        let refresh_client = cli_client.clone();
        let refresh_backend = mcp_backend.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(secs));
            loop {
                interval.tick().await;
                if let Some(backend) = refresh_backend.as_ref() {
                    match backend.refresh_specs().await {
                        Ok(specs) => {
                            let registered =
                                wf_tools::predefined::remote_tool::register_remote_tools_from_mcp_specs(
                                    &registry,
                                    backend,
                                    &specs,
                                );
                            info!(
                                "Remote tools refreshed over MCP: {} explicit tools in the backend catalogue",
                                registered
                            );
                        }
                        Err(error) => {
                            warn!(
                                error = %error,
                                "remote MCP catalogue refresh failed; keeping previous tools"
                            );
                        }
                    }
                    continue;
                }
                let Some(client) = refresh_client.as_ref() else {
                    continue;
                };
                match wf_tools::predefined::remote_tool::register_remote_tools(&registry, client)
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
    Ok(cli_client)
}

/// Resolve the backend binary through the component store once for every
/// transport. Returns the resolved path, or `None` when the backend must
/// stay disabled while keeping local tools intact; each `None` branch also
/// records its own failure reason into `readiness` so the diagnostics row
/// names the exact cause instead of a generic degradation.
async fn resolve_binary(
    config: &RemoteToolConfig,
    readiness: &SharedRemoteToolReadiness,
) -> Result<Option<String>, String> {
    let transport = if is_streamable_http(config) {
        "mcp-http"
    } else if mcp_enabled(config) {
        "mcp-stdio"
    } else {
        "subprocess"
    };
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
                        *readiness.write().await = wf_integration::RemoteToolReadiness::failed(
                            transport,
                            format!("VersionMismatch: expected {expected}, got {actual}"),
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
                        *readiness.write().await = wf_integration::RemoteToolReadiness::failed(
                            transport,
                            format!("VersionProbeFailed: {error}"),
                        );
                        return Ok(None);
                    }
                }
            }
            Ok(Some(resolved.path.to_string_lossy().into_owned()))
        }
        Err(error) => {
            warn!(
                error = %error,
                "Remote-tool component unavailable; continuing with local tools only"
            );
            *readiness.write().await = wf_integration::RemoteToolReadiness::failed(
                transport,
                format!("ComponentUnavailable: {error}"),
            );
            Ok(None)
        }
    }
}

/// Connect the explicit tools through the MCP transport and hand the live
/// backend to the caller. Shared by the unified entry so the CLI path never
/// duplicates the connection logic; registration and refresh stay with the
/// caller so both observe the same catalogue shape as the CLI path.
async fn wire_explicit_via_mcp(
    config: &RemoteToolConfig,
) -> Result<wf_tools::predefined::remote_tool::McpRemoteBackend, String> {
    let mcp = config
        .mcp
        .clone()
        .filter(|mcp| mcp.enabled)
        .ok_or_else(|| {
            "remote-tool mcp backend is not enabled; enable [remote_tool.mcp]".to_string()
        })?;
    mcp.validate()?;
    let server_config = mcp_server_config(&config.binary, &mcp, config.config_path.as_deref())?;
    let server_name = mcp.server_name.clone();
    let registry = Arc::new(wf_tools::mcp::connection::McpServerRegistry::new());
    let manager = Arc::new(wf_tools::mcp::connection::McpConnectionManager::new(
        registry,
    ));
    manager
        .connect_server(&server_name, server_config)
        .await
        .map_err(|error| format!("remote MCP backend unavailable: {error}"))?;
    let backend = wf_tools::predefined::remote_tool::McpRemoteBackend::new(
        Arc::clone(&manager),
        server_name.clone(),
        config.clone(),
    );
    Ok(backend)
}

fn mcp_enabled(config: &RemoteToolConfig) -> bool {
    config.mcp.as_ref().is_some_and(|mcp| mcp.enabled)
}

/// Whether the enabled MCP backend reaches the server over HTTP instead of
/// spawning a local subprocess.
fn is_streamable_http(config: &RemoteToolConfig) -> bool {
    config
        .mcp
        .as_ref()
        .is_some_and(|mcp| mcp.enabled && mcp.transport == RemoteToolMcpTransport::StreamableHttp)
}

/// Binary resolution is only needed by paths that spawn ssh-wrapper: the
/// short subprocess client, MCP stdio, and same-name proxy handlers. An
/// enabled streamable-http backend without proxy connects by URL alone.
fn binary_required(config: &RemoteToolConfig) -> bool {
    !is_streamable_http(config) || config.proxy_enabled
}

/// MCP server configuration for the remote backend. Stdio reuses the
/// resolved CLI binary; streamable HTTP connects to the configured URL.
fn mcp_server_config(
    binary: &str,
    mcp: &RemoteToolMcpConfig,
    config_path: Option<&str>,
) -> Result<McpServerConfig, String> {
    // Disabled-by-default base: the remote backend is allowlisted by the
    // parent connection policy, not by per-server disabled flags.
    let base = || wf_types::tool::mcp_connection::McpServerConfigBase {
        disabled: None,
        timeout: None,
        always_allow: None,
        disabled_tools: None,
        lifecycle: None,
        idle_timeout: None,
        health_check_interval: None,
        expected_catalog_fingerprint: None,
    };
    match mcp.transport {
        RemoteToolMcpTransport::Stdio => {
            let args = mcp.stdio_args(config_path);
            Ok(McpServerConfig::Stdio(McpStdioConfig {
                base: base(),
                command: binary.to_string(),
                args: Some(args),
                cwd: None,
                env: None,
            }))
        }
        RemoteToolMcpTransport::StreamableHttp => {
            let url = mcp
                .url
                .clone()
                .filter(|url| !url.trim().is_empty())
                .ok_or_else(|| {
                    "remote-tool mcp url is required for streamable-http transport".to_string()
                })?;
            Ok(McpServerConfig::StreamableHttp(
                wf_types::tool::mcp_connection::McpStreamableHttpConfig {
                    base: base(),
                    url,
                    headers: None,
                    proxy: None,
                    no_proxy: None,
                },
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with(mcp: Option<RemoteToolMcpConfig>, proxy_enabled: bool) -> RemoteToolConfig {
        RemoteToolConfig {
            enabled: true,
            mcp,
            proxy_enabled,
            ..RemoteToolConfig::default()
        }
    }

    fn http_mcp(enabled: bool) -> RemoteToolMcpConfig {
        RemoteToolMcpConfig {
            enabled,
            transport: RemoteToolMcpTransport::StreamableHttp,
            url: Some("http://127.0.0.1:9100/mcp".to_string()),
            ..RemoteToolMcpConfig::default()
        }
    }

    #[test]
    fn cli_path_requires_binary() {
        assert!(binary_required(&config_with(None, false)));
    }

    #[test]
    fn mcp_stdio_requires_binary() {
        let mcp = RemoteToolMcpConfig {
            enabled: true,
            ..RemoteToolMcpConfig::default()
        };
        assert!(binary_required(&config_with(Some(mcp), false)));
    }

    #[test]
    fn mcp_http_skips_binary_unless_proxy_enabled() {
        let config = config_with(Some(http_mcp(true)), false);
        assert!(is_streamable_http(&config));
        assert!(!binary_required(&config));
        assert!(binary_required(&config_with(Some(http_mcp(true)), true)));
    }

    #[test]
    fn disabled_mcp_http_config_still_uses_cli_binary() {
        let config = config_with(Some(http_mcp(false)), false);
        assert!(!is_streamable_http(&config));
        assert!(binary_required(&config));
    }
}
