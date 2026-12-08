//! Remote-tool wiring for the runtime tool registry.
//!
//! Single entry dispatches on the configured transport: explicit `remote_*`
//! tools register first against the live backend catalogue; same-name proxy
//! overrides apply second so shadowing order is deterministic. A disabled
//! backend is a no-op; a failing backend warns and keeps the local registry
//! intact. Proxy mode requires a remote root and honors the per-tool opt-out
//! list; a catalogue refresh interval enables background refresh without
//! blocking startup. Remote service placement and tool routing are
//! orthogonal layers and may stack.

use std::sync::Arc;

use tracing::{info, warn};

use wf_integration::component::{probe_binary_version, version_matches};
use wf_integration::remote_tool::{
    RemoteToolConfig, RemoteToolMcpConfig, RemoteToolMcpTransport, SharedRemoteToolClient,
    SshWrapperClient,
};
use wf_types::tool::mcp_connection::{McpServerConfig, McpStdioConfig};

/// Build the shared backend client and register explicit tools plus the
/// optional same-name proxy. Single entry: explicit transport follows the
/// configured backend while proxy stays on the short subprocess path.
/// Returns the CLI client when one was created so later reconfiguration can
/// reuse it; the MCP path keeps its manager alive through the registered
/// handlers and returns no CLI client.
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
    config.binary = match resolve_binary(&config).await? {
        Some(path) => path,
        None => return Ok(None),
    };
    let refresh_secs = config.refresh_interval_secs;
    let mcp_on = mcp_enabled(&config);
    let mut cli_client: Option<SharedRemoteToolClient> = None;
    if mcp_on {
        match wire_explicit_via_mcp(tool_registry, &config).await {
            Ok(()) => {}
            Err(error) => {
                warn!(
                    error = %error,
                    "remote MCP backend unavailable; continuing with local tools only"
                );
            }
        }
    } else {
        let client: SharedRemoteToolClient = Arc::new(SshWrapperClient::new(config.clone()));
        match wf_tools::predefined::remote_tool::register_remote_tools(tool_registry, &client).await
        {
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
                        "remote proxy over MCP is not served by the MCP transport; proxy handlers use the short subprocess path while explicit tools use MCP"
                    );
                }
                cli_client = Some(created.clone());
                created
            }
        };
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
        let refresh_client = cli_client.clone();
        let refresh_mcp = mcp_on;
        let refresh_config = config.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(secs));
            loop {
                interval.tick().await;
                if refresh_mcp {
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
        let _ = refresh_config;
    }
    Ok(cli_client)
}

/// Resolve the backend binary through the component store once for every
/// transport. Returns the resolved path, or `None` when the backend must
/// stay disabled while keeping local tools intact.
async fn resolve_binary(config: &RemoteToolConfig) -> Result<Option<String>, String> {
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
            Ok(Some(resolved.path.to_string_lossy().into_owned()))
        }
        Err(error) => {
            warn!(
                error = %error,
                "Remote-tool component unavailable; continuing with local tools only"
            );
            Ok(None)
        }
    }
}

/// Register explicit tools through the MCP transport. Shared by the unified
/// entry so the CLI path never duplicates the connection logic.
async fn wire_explicit_via_mcp(
    tool_registry: &Arc<wf_tools::registry::ToolRegistry>,
    config: &RemoteToolConfig,
) -> Result<(), String> {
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
    let specs = backend.list_specs();
    if specs.is_empty() {
        warn!("remote MCP backend returned no tools; continuing with local tools only");
    }
    let registered = wf_tools::predefined::remote_tool::register_remote_tools_from_mcp_specs(
        tool_registry,
        &backend,
        &specs,
    );
    info!(
        server = %server_name,
        registered,
        "Remote tools registered over MCP: explicit tools from the backend catalogue"
    );
    Ok(())
}

fn mcp_enabled(config: &RemoteToolConfig) -> bool {
    config.mcp.as_ref().is_some_and(|mcp| mcp.enabled)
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
