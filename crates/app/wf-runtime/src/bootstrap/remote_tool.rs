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
use wf_integration::remote_tool::{
    RemoteToolConfig, RemoteToolMcpConfig, RemoteToolMcpTransport, SharedRemoteToolClient,
    SshWrapperClient,
};
use wf_types::tool::mcp_connection::{McpServerConfig, McpStdioConfig};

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

/// Whether the MCP backend takes precedence over the CLI subprocess path.
fn mcp_enabled(config: &RemoteToolConfig) -> bool {
    config
        .mcp
        .as_ref()
        .is_some_and(|mcp| mcp.enabled)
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

/// Wire explicit `remote_*` tools over MCP instead of short subprocesses.
/// Connection allowlist, proxy root and envelope semantics stay identical;
/// only the transport differs. Returns the backend when connected so later
/// reconfiguration can reuse it.
#[allow(dead_code)]
pub async fn wire_remote_tools_via_mcp(
    tool_registry: &Arc<wf_tools::registry::ToolRegistry>,
    config: RemoteToolConfig,
) -> Result<Option<wf_tools::predefined::remote_tool::McpRemoteBackend>, String> {
    if !config.enabled {
        return Ok(None);
    }
    config.validate()?;
    let mcp = config.mcp.clone().filter(|mcp| mcp.enabled).ok_or_else(|| {
        "remote-tool mcp backend is not enabled; enable [remote_tool.mcp]".to_string()
    })?;
    mcp.validate()?;
    // Resolve the binary first so stdio inherits the component store path.
    let mut config = config;
    match super::component::resolve_for(config.component_request()).await {
        Ok(resolved) => {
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
    let server_config =
        mcp_server_config(&config.binary, &mcp, config.config_path.as_deref())?;
    let server_name = mcp.server_name.clone();
    let registry = Arc::new(wf_tools::mcp::connection::McpServerRegistry::new());
    let manager = Arc::new(wf_tools::mcp::connection::McpConnectionManager::new(
        registry,
    ));
    if let Err(error) = manager.connect_server(&server_name, server_config).await {
        warn!(
            error = %error,
            "remote MCP backend unavailable; continuing with local tools only"
        );
        return Ok(None);
    }
    let backend = wf_tools::predefined::remote_tool::McpRemoteBackend::new(
        Arc::clone(&manager),
        server_name.clone(),
        config.clone(),
    );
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
        server = %server_name,
        registered,
        "Remote tools registered over MCP: explicit tools from the backend catalogue"
    );
    if config.proxy_enabled {
        warn!(
            "remote proxy over MCP is not wired in this stage; CLI path still serves proxy mode"
        );
    }
    if mcp_enabled(&config) {
        info!(
            server = %server_name,
            "Remote MCP backend active; CLI subprocess path superseded for explicit tools"
        );
    }
    Ok(Some(backend))
}
