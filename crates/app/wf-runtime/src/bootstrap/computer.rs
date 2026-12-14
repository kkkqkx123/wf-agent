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
use std::time::Duration;

use tracing::{info, warn};

use wf_integration::component::{probe_binary_version, version_matches};
use wf_integration::{
    computer_server_config, resolve_computer_token, ComputerBackend, ComputerConfig, ComputerError,
    ComputerReadiness, SharedComputerReadiness, DRIVER_SESSION_IDLE_TTL_MS,
};
use wf_tools::predefined::computer::{
    estimate_computer_cost, register_computer_tools, ComputerDriver,
};
use wf_tools::registry::ToolRegistry;

/// Assemble the computer backend and register its tools.
///
/// Returns the live driver when the backend came up so the host can retain
/// it for execution-end release and live observability. A disabled or
/// degraded section yields no driver. Only an enabled and required section
/// that cannot come up fails; everything else degrades with a warning.
pub async fn wire_computer_tools(
    tool_registry: &Arc<ToolRegistry>,
    config: ComputerConfig,
    readiness: &SharedComputerReadiness,
) -> Result<Option<ComputerDriver>, String> {
    if !config.enabled {
        return Ok(None);
    }
    // Record a rejected config under the same vocabulary as a driver failure,
    // so diagnostics can explain why no tools were registered.
    if let Err(error) = config.validate() {
        let state = ComputerReadiness::failed(config.backend.as_str(), format!("Config: {error}"))
            .with_required(config.required);
        *readiness.write().await = state;
        return Err(error);
    }
    match start(tool_registry, &config, readiness).await {
        Ok(driver) => Ok(Some(driver)),
        Err(error) => {
            // One record for both policies: `required` only changes whether
            // startup continues, not why the backend is unavailable.
            *readiness.write().await = ComputerReadiness::failed(
                config.backend.as_str(),
                format!("{}: {}", ComputerReadiness::class_of(&error), error),
            )
            .with_required(config.required);
            if config.required {
                return Err(format!(
                    "computer-use backend is enabled and required but unavailable: {error}. Set \
                     [computer].required = false to run without computer tools"
                ));
            }
            warn!(
                error = %error,
                "computer-use backend unavailable; continuing without computer tools"
            );
            Ok(None)
        }
    }
}

/// Bring the backend up and register every allowed tool.
async fn start(
    tool_registry: &Arc<ToolRegistry>,
    config: &ComputerConfig,
    readiness: &SharedComputerReadiness,
) -> Result<ComputerDriver, ComputerError> {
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

    // One budget covers the whole bring-up: the handshake and the catalogue
    // read are what a `required` section promises, and a deadline the operator
    // configured must not be spent twice.
    let budget = Duration::from_millis(config.startup_timeout_ms);
    let deadline = tokio::time::Instant::now() + budget;

    match tokio::time::timeout_at(
        deadline,
        manager.connect_server(&config.server_name, server_config),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            return Err(ComputerError::HandshakeFailed {
                backend: config.backend.as_str(),
                detail: error.to_string(),
            })
        }
        Err(_) => {
            // Cancelling the connect leaves the entry registered but never
            // connected; dropping it lets a retry start from a clean slate.
            let _ = manager.disconnect(&config.server_name).await;
            return Err(startup_timeout(config, "handshake"));
        }
    }

    let driver = ComputerDriver::new(
        Arc::clone(&manager),
        config.server_name.clone(),
        config.clone(),
    );
    let tools = match tokio::time::timeout_at(deadline, driver.discover()).await {
        Ok(Ok(tools)) => tools,
        Ok(Err(error)) => {
            return Err(ComputerError::HandshakeFailed {
                backend: config.backend.as_str(),
                detail: error.to_string(),
            })
        }
        Err(_) => return Err(startup_timeout(config, "tool discovery")),
    };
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
    let cost = estimate_computer_cost(&tools, config);
    info!(
        backend = config.backend.as_str(),
        server = %config.server_name,
        discovered = tools.len(),
        registered,
        gated,
        direct = cost.direct,
        discoverable = cost.discoverable,
        excluded = cost.excluded,
        est_tokens = cost.est_tokens,
        call_timeout_ms = config.call_timeout_ms,
        startup_timeout_ms = config.startup_timeout_ms,
        session_ttl_ms = DRIVER_SESSION_IDLE_TTL_MS,
        "Computer tools registered: desktop actions are session-bound, input is serialized, and \
         gated calls require approval"
    );
    if let Some(budget) = config.cost_budget_tokens {
        if cost.est_tokens > budget {
            warn!(
                backend = config.backend.as_str(),
                est_tokens = cost.est_tokens,
                budget,
                "computer tool surface exceeds the configured cost budget; continuing without blocking"
            );
        }
    }
    if !config.allow_unrestricted {
        info!(
            "Computer driver starts with the unrestricted permission mode disabled; the framework \
             approval gate is advisory and auditable, not an isolation boundary"
        );
    }
    *readiness.write().await = ComputerReadiness::ready(config.backend.as_str(), registered)
        .with_required(config.required)
        .with_sessions(driver.active_session_count(), driver.last_release())
        .with_cost(
            cost.direct,
            cost.discoverable,
            cost.excluded,
            cost.est_tokens,
        );
    Ok(driver)
}

/// The failure an operator can act on: which phase ran out, over which
/// target, and how long it was given.
fn startup_timeout(config: &ComputerConfig, phase: &str) -> ComputerError {
    let target = match config.backend {
        ComputerBackend::Desktop => format!("binary '{}'", config.binary),
        ComputerBackend::Container => format!(
            "endpoint '{}'",
            config.url.as_deref().unwrap_or("<no url configured>")
        ),
    };
    ComputerError::HandshakeFailed {
        backend: config.backend.as_str(),
        detail: format!(
            "{phase} did not finish within startupTimeoutMs = {}; {target}",
            config.startup_timeout_ms
        ),
    }
}

/// Resolve the driver executable through the component store, then `PATH`.
async fn resolve_binary(config: &ComputerConfig) -> Result<String, ComputerError> {
    let resolved = super::component::resolve_for(config.component_request())
        .await
        .map_err(|detail| ComputerError::ComponentUnavailable {
            id: config.component.id.trim().to_string(),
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

    async fn wire(config: ComputerConfig) -> Result<Option<ComputerDriver>, String> {
        let registry = Arc::new(ToolRegistry::new());
        let readiness = wf_integration::new_readiness();
        wire_computer_tools(&registry, config, &readiness).await
    }

    #[tokio::test]
    async fn a_disabled_section_registers_nothing() {
        let driver = wire(ComputerConfig::default()).await.expect("no-op");
        assert!(driver.is_none());
    }

    #[tokio::test]
    async fn an_invalid_section_fails_regardless_of_required() {
        let result = wire(ComputerConfig {
            enabled: true,
            required: false,
            backend: ComputerBackend::Container,
            url: None,
            ..ComputerConfig::default()
        })
        .await;
        let error = match result {
            Ok(_) => panic!("invalid config"),
            Err(error) => error,
        };
        assert!(error.contains("url is required"), "{error}");
    }

    #[tokio::test]
    async fn an_optional_section_degrades_and_records_the_reason() {
        // No driver binary is installed in the test environment, so the
        // desktop backend cannot come up. The degraded state must still say
        // why, so the diagnostics surface can answer later.
        let registry = Arc::new(ToolRegistry::new());
        let readiness = wf_integration::new_readiness();
        let driver = wire_computer_tools(
            &registry,
            ComputerConfig {
                enabled: true,
                required: false,
                binary: "/nonexistent/cua-driver".to_string(),
                component: wf_integration::ComponentSpec::default(),
                ..ComputerConfig::default()
            },
            &readiness,
        )
        .await
        .expect("optional backend degrades");
        assert!(driver.is_none());
        let state = readiness.read().await;
        assert!(state.enabled);
        assert!(!state.ready);
        let reason = state.reason.as_deref().expect("a reason is recorded");
        // The class is the bootstrap's own error vocabulary; which of the two
        // resolution failures fires depends on the component store path.
        assert!(
            reason.contains("ComponentUnavailable") || reason.contains("BinaryMissing"),
            "{reason}"
        );
        assert!(reason.contains("/nonexistent/cua-driver"), "{reason}");
    }

    #[tokio::test]
    async fn a_required_section_fails_with_a_repair_hint() {
        let result = wire(ComputerConfig {
            enabled: true,
            required: true,
            binary: "/nonexistent/cua-driver".to_string(),
            component: wf_integration::ComponentSpec::default(),
            ..ComputerConfig::default()
        })
        .await;
        let error = match result {
            Ok(_) => panic!("required backend must fail"),
            Err(error) => error,
        };
        assert!(error.contains("required"), "{error}");
        assert!(error.contains("required = false"), "{error}");
    }

    /// A listener that accepts the connection and never answers: the handshake
    /// cannot complete, so only the configured budget can end the attempt.
    fn silent_endpoint() -> std::net::SocketAddr {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("local addr");
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => held.push(stream),
                    Err(_) => break,
                }
            }
        });
        addr
    }

    #[tokio::test]
    async fn a_silent_endpoint_fails_within_the_startup_budget() {
        let addr = silent_endpoint();
        let budget_ms: u64 = 400;
        let started = std::time::Instant::now();
        let result = wire(ComputerConfig {
            enabled: true,
            required: true,
            backend: ComputerBackend::Container,
            url: Some(format!("http://{addr}/mcp")),
            startup_timeout_ms: budget_ms,
            ..ComputerConfig::default()
        })
        .await;
        let error = match result {
            Ok(_) => panic!("a silent endpoint must fail"),
            Err(error) => error,
        };
        let elapsed = started.elapsed();
        // The message has to name the phase, the target and the budget; an
        // operator reading one log line should not have to guess which of the
        // two phases ran out.
        assert!(error.contains("startupTimeoutMs"), "{error}");
        assert!(error.contains(&addr.to_string()), "{error}");
        assert!(
            elapsed >= Duration::from_millis(budget_ms * 8 / 10),
            "failed before the budget expired: {elapsed:?}"
        );
        // The upper bound is deliberately generous, not a second budget
        // pin: on a loaded CI worker the timer can fire seconds late
        // (observed >3x the budget under parallel load), while the
        // product timeout still guarantees termination. What this guards
        // is a hang or a wrong-magnitude timeout, never sub-second
        // scheduling noise; the lower bound above pins the ~budget
        // behavior.
        assert!(
            elapsed <= Duration::from_millis(budget_ms) + Duration::from_secs(30),
            "overran the budget: {elapsed:?}"
        );
    }
}
