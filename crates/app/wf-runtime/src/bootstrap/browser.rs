//! Browser-use wiring for the runtime tool registry.
//!
//! The backend assembles after the local registry, like every other
//! external integration, but its failure policy mirrors the computer
//! backend's: an enabled section is a promise, and a browser tool that
//! never came up would leave the model retrying a tool that does not
//! exist. A required section therefore fails startup; an optional one
//! degrades to "no browser tools" plus a warning that names the repair.

use std::sync::Arc;
use std::time::Duration;

use tracing::{info, warn};

use wf_integration::component::{probe_binary_version, version_matches};
use wf_integration::{
    browser_target, probe_browser, BrowserConfig, BrowserError, BrowserReadiness,
    SharedBrowserReadiness,
};
use wf_tools::predefined::browser::{register_browser_tools, BrowserDriver};
use wf_tools::registry::ToolRegistry;

/// Assemble the browser backend and register its tools.
///
/// Returns the live driver when the backend came up so the host can retain
/// it for execution-end release and live observability. A disabled or
/// degraded section yields no driver. Only an enabled and required section
/// that cannot come up fails; everything else degrades with a warning.
pub async fn wire_browser_tools(
    tool_registry: &Arc<ToolRegistry>,
    config: BrowserConfig,
    readiness: &SharedBrowserReadiness,
) -> Result<Option<BrowserDriver>, String> {
    if !config.enabled {
        return Ok(None);
    }
    if let Err(error) = config.validate() {
        let state =
            BrowserReadiness::failed(format!("Config: {error}")).with_required(config.required);
        *readiness.write().await = state;
        return Err(error);
    }
    match start(tool_registry, &config, readiness).await {
        Ok(driver) => Ok(Some(driver)),
        Err(error) => {
            *readiness.write().await = BrowserReadiness::failed(format!(
                "{}: {error}",
                BrowserReadiness::class_of(&error)
            ))
            .with_required(config.required);
            if config.required {
                return Err(format!(
                    "browser backend is enabled and required but unavailable: {error}. Set \
                     [browser].required = false to run without browser tools"
                ));
            }
            warn!(
                error = %error,
                "browser backend unavailable; continuing without browser tools"
            );
            Ok(None)
        }
    }
}

/// Bring the backend up and register its tools.
async fn start(
    tool_registry: &Arc<ToolRegistry>,
    config: &BrowserConfig,
    readiness: &SharedBrowserReadiness,
) -> Result<BrowserDriver, BrowserError> {
    let exe = resolve_binary(config).await?;
    let target = browser_target(config, Some(&exe))?;

    // The probe carries the whole startup budget: the skill guide read and
    // the script round are what a `required` section promises, and a
    // deadline the operator configured must not be spent twice.
    probe_browser(&target, Duration::from_millis(config.startup_timeout_ms)).await?;

    let driver = BrowserDriver::new(target, config.clone());
    let registered = register_browser_tools(tool_registry, &driver);
    info!(
        backend = "ego",
        registered,
        call_timeout_ms = config.call_timeout_ms,
        startup_timeout_ms = config.startup_timeout_ms,
        "Browser tools registered: scripts run bound to one task space per execution, \
         calls are serialized, and gated runs require approval"
    );
    *readiness.write().await = BrowserReadiness::ready(registered)
        .with_required(config.required)
        .with_spaces(driver.spaces_count().await, None);
    Ok(driver)
}

/// Resolve the browser executable through the component store, then `PATH`.
async fn resolve_binary(config: &BrowserConfig) -> Result<String, BrowserError> {
    let resolved = super::component::resolve_for(config.component_request())
        .await
        .map_err(|detail| BrowserError::ComponentUnavailable {
            id: config.component.id.trim().to_string(),
            detail,
        })?;
    if let Some(expected) = resolved.requested_version.as_deref() {
        match probe_binary_version(&resolved.path).await {
            Ok(actual) if version_matches(expected, &actual) => {}
            Ok(actual) => {
                return Err(BrowserError::BinaryMissing {
                    binary: resolved.path.display().to_string(),
                    detail: format!("reports version {actual}, configuration pins {expected}"),
                })
            }
            Err(error) => {
                return Err(BrowserError::BinaryMissing {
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

    async fn wire(config: BrowserConfig) -> Result<Option<BrowserDriver>, String> {
        let registry = Arc::new(ToolRegistry::new());
        let readiness = wf_integration::new_browser_readiness();
        wire_browser_tools(&registry, config, &readiness).await
    }

    #[tokio::test]
    async fn a_disabled_section_registers_nothing() {
        assert!(wire(BrowserConfig::default())
            .await
            .expect("no-op")
            .is_none());
    }

    #[tokio::test]
    async fn an_invalid_section_fails_regardless_of_required() {
        let result = wire(BrowserConfig {
            enabled: true,
            required: false,
            binary: "  ".to_string(),
            ..BrowserConfig::default()
        })
        .await;
        let error = match result {
            Ok(_) => panic!("invalid config"),
            Err(error) => error,
        };
        assert!(error.contains("binary"), "{error}");
    }

    #[tokio::test]
    async fn an_optional_section_degrades_and_records_the_reason() {
        let registry = Arc::new(ToolRegistry::new());
        let readiness = wf_integration::new_browser_readiness();
        wire_browser_tools(
            &registry,
            BrowserConfig {
                enabled: true,
                required: false,
                binary: "/nonexistent/ego-browser".to_string(),
                component: wf_integration::ComponentSpec::default(),
                ..BrowserConfig::default()
            },
            &readiness,
        )
        .await
        .expect("optional backend degrades");
        let state = readiness.read().await;
        assert!(state.enabled);
        assert!(!state.ready);
        let reason = state.reason.as_deref().expect("a reason is recorded");
        assert!(
            reason.contains("ComponentUnavailable") || reason.contains("BinaryMissing"),
            "{reason}"
        );
    }

    #[tokio::test]
    async fn a_required_section_fails_with_a_repair_hint() {
        let result = wire(BrowserConfig {
            enabled: true,
            required: true,
            binary: "/nonexistent/ego-browser".to_string(),
            component: wf_integration::ComponentSpec::default(),
            ..BrowserConfig::default()
        })
        .await;
        let error = match result {
            Ok(_) => panic!("required backend must fail"),
            Err(error) => error,
        };
        assert!(error.contains("required"), "{error}");
        assert!(error.contains("required = false"), "{error}");
    }
}
