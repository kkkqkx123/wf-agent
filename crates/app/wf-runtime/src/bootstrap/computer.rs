//! Computer-use wiring for the runtime tool registry.
//!
//! The backend is assembled after the local registry, like every other
//! external integration, but its failure policy is deliberately stricter: an
//! enabled section is a promise, and a driver that never came up would leave
//! the model retrying a tool that does not exist. A required section
//! therefore fails startup; an optional one degrades to "no computer tools"
//! plus a warning that names the repair.
//!
//! The connection lives on a private server registry. Sharing the global MCP
//! manager would make the generic registrar expose `mcp_computer__*` copies of
//! the same tools, which is exactly the double exposure internalization
//! exists to avoid.

use std::sync::Arc;

use tracing::{info, warn};

use wf_integration::component::{probe_binary_version, version_matches};
use wf_integration::{
    computer_server_config, resolve_computer_token, ComputerConfig, ComputerError,
    DRIVER_SESSION_IDLE_TTL_MS,
};
use wf_tools::predefined::computer::{register_computer_tools, ComputerDriver};
use wf_tools::registry::ToolRegistry;

/// Assemble the computer backend and register its tools.
///
/// Returns an error only for a section that is enabled and required;
/// everything else is a warning so a half-configured desktop cannot take the
/// whole runtime down with it.
pub async fn wire_computer_tools(
    tool_registry: &Arc<ToolRegistry>,
    config: ComputerConfig,
) -> Result<(), String> {
    if !config.enabled {
        return Ok(());
    }
    config.validate()?;
    match start(tool_registry, &config).await {
        Ok(()) => Ok(()),
        Err(error) if config.required => Err(format!(
            "computer-use backend is enabled and required but unavailable: {error}. Set \
             [computer].required = false to run without computer tools"
        )),
        Err(error) => {
            warn!(
                error = %error,
                "computer-use backend unavailable; continuing without computer tools"
            );
            Ok(())
        }
    }
}

/// Bring the backend up and register every allowed tool.
async fn start(
    tool_registry: &Arc<ToolRegistry>,
    config: &ComputerConfig,
) -> Result<(), ComputerError> {
    let binary = match config.binary_required() {
        true => Some(resolve_binary(config).await?),
        false => None,
    };
    let token = resolve_computer_token(config)?;
    let server_config = computer_server_config(config, binary.as_deref(), token.as_deref())?;

    let registry = Arc::new(wf_tools::mcp::connection::McpServerRegistry::new());
    let manager = Arc::new(wf_tools::mcp::connection::McpConnectionManager::new(
        registry,
    ));
    manager
        .connect_server(&config.server_name, server_config)
        .await
        .map_err(|error| ComputerError::HandshakeFailed {
            backend: config.backend.as_str(),
            detail: error.to_string(),
        })?;

    let driver = ComputerDriver::new(
        Arc::clone(&manager),
        config.server_name.clone(),
        config.clone(),
    );
    let tools = driver
        .discover()
        .await
        .map_err(|error| ComputerError::HandshakeFailed {
            backend: config.backend.as_str(),
            detail: error.to_string(),
        })?;
    if tools.is_empty() {
        return Err(ComputerError::CatalogEmpty {
            server: config.server_name.clone(),
        });
    }
    let registered = register_computer_tools(tool_registry, &driver, &tools);
    if registered == 0 {
        return Err(ComputerError::CatalogEmpty {
            server: config.server_name.clone(),
        });
    }
    let gated = tools
        .iter()
        .filter(|tool| {
            wf_tools::predefined::computer::static_policy(&tool.name)
                .map(|policy| policy.manual_gate)
                .unwrap_or(true)
        })
        .count();
    info!(
        backend = config.backend.as_str(),
        server = %config.server_name,
        discovered = tools.len(),
        registered,
        gated,
        session_ttl_ms = DRIVER_SESSION_IDLE_TTL_MS,
        "Computer tools registered: desktop actions are session-bound, input is serialized, and \
         gated calls require approval"
    );
    if !config.allow_unrestricted {
        info!(
            "Computer driver starts with the unrestricted permission mode disabled; the framework \
             approval gate is advisory and auditable, not an isolation boundary"
        );
    }
    Ok(())
}

/// Resolve the driver executable through the component store, then `PATH`.
async fn resolve_binary(config: &ComputerConfig) -> Result<String, ComputerError> {
    let resolved = super::component::resolve_for(config.component_request())
        .await
        .map_err(|detail| ComputerError::ComponentUnavailable {
            id: config.component.trim().to_string(),
            detail,
        })?;
    if let Some(expected) = resolved.requested_version.as_deref() {
        match probe_binary_version(&resolved.path).await {
            Ok(actual) if version_matches(expected, &actual) => {}
            Ok(actual) => {
                return Err(ComputerError::BinaryMissing {
                    binary: resolved.path.display().to_string(),
                    detail: format!("reports version {actual}, configuration pins {expected}"),
                })
            }
            Err(error) => {
                return Err(ComputerError::BinaryMissing {
                    binary: resolved.path.display().to_string(),
                    detail: format!("version probe failed: {error}"),
                })
            }
        }
    }
    Ok(resolved.path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_integration::ComputerBackend;

    async fn wire(config: ComputerConfig) -> Result<(), String> {
        let registry = Arc::new(ToolRegistry::new());
        wire_computer_tools(&registry, config).await
    }

    #[tokio::test]
    async fn a_disabled_section_registers_nothing() {
        wire(ComputerConfig::default()).await.expect("no-op");
    }

    #[tokio::test]
    async fn an_invalid_section_fails_regardless_of_required() {
        let error = wire(ComputerConfig {
            enabled: true,
            required: false,
            backend: ComputerBackend::Container,
            url: None,
            ..ComputerConfig::default()
        })
        .await
        .expect_err("invalid config");
        assert!(error.contains("url is required"), "{error}");
    }

    #[tokio::test]
    async fn an_optional_section_degrades_instead_of_failing() {
        // No driver binary is installed in the test environment, so the
        // desktop backend cannot come up.
        let result = wire(ComputerConfig {
            enabled: true,
            required: false,
            binary: "/nonexistent/cua-driver".to_string(),
            component: String::new(),
            ..ComputerConfig::default()
        })
        .await;
        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn a_required_section_fails_with_a_repair_hint() {
        let error = wire(ComputerConfig {
            enabled: true,
            required: true,
            binary: "/nonexistent/cua-driver".to_string(),
            component: String::new(),
            ..ComputerConfig::default()
        })
        .await
        .expect_err("required backend must fail");
        assert!(error.contains("required"), "{error}");
        assert!(error.contains("required = false"), "{error}");
    }
}
