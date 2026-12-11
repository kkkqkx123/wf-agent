//! Unified external-integration status report.
//!
//! One read answers "which integrations are on, which are serving, and which
//! failure matters". The view is assembled from cached live state only: no
//! probe, no breaker mutation, no outbound request. Frontend, CLI and TUI
//! consume this single report instead of recombining `/health` and the
//! code-context diagnostic, so all three speak one vocabulary.

use serde::Serialize;

use crate::infra::context::ApiContext;
use crate::infra::diagnostics::code_context;

/// Status of one external integration as an operator reads it.
///
/// The three states an operator must tell apart are all representable:
/// switched off (`enabled == false`), serving (`ready`), and enabled but not
/// serving. The latter splits into a degraded optional integration
/// (`degraded`, startup continues) and a blocking hard dependency
/// (`blocking`, startup would have failed).
#[derive(Debug, Clone, Serialize)]
pub struct IntegrationStatus {
    /// Stable identifier (`code_context`, `computer`, `browser`,
    /// `remote_tool`).
    pub id: &'static str,
    /// Human-facing display name.
    pub name: &'static str,
    /// Whether the integration is switched on in the effective config.
    pub enabled: bool,
    /// Whether its tools are registered and callable right now.
    pub ready: bool,
    /// Enabled but not serving; startup continues without it.
    pub degraded: bool,
    /// Enabled, required and not serving; this failure blocks startup.
    pub blocking: bool,
    /// Single-line verdict for operators.
    pub summary: String,
    /// Failure class plus detail, present when enabled but not serving.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl IntegrationStatus {
    /// The disabled shape: an intentional absence, not a failure.
    fn disabled(id: &'static str, name: &'static str, summary: impl Into<String>) -> Self {
        Self {
            id,
            name,
            enabled: false,
            ready: false,
            degraded: false,
            blocking: false,
            summary: summary.into(),
            detail: None,
        }
    }
}

/// Aggregate report over the four external integrations, in a fixed order,
/// plus the plugin-declared integration backends the supervisor currently
/// holds.
#[derive(Debug, Clone, Serialize)]
pub struct IntegrationStatusReport {
    /// One entry per integration, always in the same order.
    pub items: Vec<IntegrationStatus>,
    /// Plugin-declared integration backends, as the runtime supervisor last
    /// published them. Empty while no plugin backend is active.
    pub plugin_backends: Vec<wf_integration::PluginBackendStatus>,
    /// Global one-line verdict, highest severity first.
    pub summary: String,
}

/// Assemble the unified report from cached live state.
pub async fn integration_status(ctx: &ApiContext) -> IntegrationStatusReport {
    let items = vec![
        code_context_item(ctx),
        computer_item(ctx).await,
        browser_item(ctx).await,
        remote_tool_item(ctx).await,
    ];
    let plugin_backends = match ctx.plugin_backends() {
        Some(statuses) => statuses.read(),
        None => Vec::new(),
    };
    let summary = summarize(&items, &plugin_backends);
    IntegrationStatusReport {
        items,
        plugin_backends,
        summary,
    }
}

fn code_context_item(ctx: &ApiContext) -> IntegrationStatus {
    let diagnostic = code_context(ctx);
    let degraded = diagnostic.enabled && !diagnostic.usable;
    IntegrationStatus {
        id: "code_context",
        name: "Code context",
        enabled: diagnostic.enabled,
        ready: diagnostic.usable,
        degraded,
        // The code-context service degrades by design; it never blocks
        // startup, so there is no required semantics to surface here.
        blocking: false,
        summary: diagnostic.summary,
        detail: None,
    }
}

async fn computer_item(ctx: &ApiContext) -> IntegrationStatus {
    let Some(readiness) = ctx.computer_readiness() else {
        return IntegrationStatus::disabled(
            "computer",
            "Computer use",
            "no [computer] section is configured",
        );
    };
    let state = readiness.read().await.clone();
    from_readiness(
        "computer",
        "Computer use",
        state.enabled,
        state.ready,
        state.required,
        state.reason.clone(),
        || format!("{} computer tools registered", state.registered),
        "computer tools are disabled",
        "enabled and required: this failure blocks startup",
        "enabled but degraded: continuing without computer tools",
    )
}

async fn browser_item(ctx: &ApiContext) -> IntegrationStatus {
    let Some(readiness) = ctx.browser_readiness() else {
        return IntegrationStatus::disabled(
            "browser",
            "Browser use",
            "no [browser] section is configured",
        );
    };
    let state = readiness.read().await.clone();
    from_readiness(
        "browser",
        "Browser use",
        state.enabled,
        state.ready,
        state.required,
        state.reason.clone(),
        || format!("{} browser tools registered", state.registered),
        "browser tools are disabled",
        "enabled and required: this failure blocks startup",
        "enabled but degraded: continuing without browser tools",
    )
}

/// Shared shaping for the two readiness-backed integrations so computer and
/// browser report with the same vocabulary.
#[allow(clippy::too_many_arguments)]
fn from_readiness(
    id: &'static str,
    name: &'static str,
    enabled: bool,
    ready: bool,
    required: bool,
    reason: Option<String>,
    ready_summary: impl FnOnce() -> String,
    disabled_summary: &str,
    blocking_summary: &str,
    degraded_summary: &str,
) -> IntegrationStatus {
    if !enabled {
        return IntegrationStatus::disabled(id, name, disabled_summary);
    }
    let degraded = !ready;
    let blocking = degraded && required;
    let summary = if ready {
        ready_summary()
    } else if blocking {
        blocking_summary.to_string()
    } else {
        degraded_summary.to_string()
    };
    IntegrationStatus {
        id,
        name,
        enabled,
        ready,
        degraded,
        blocking,
        summary,
        detail: reason,
    }
}

/// Remote tools never block startup (no `required` semantic), so an enabled
/// but unavailable backend is always a plain degradation. An unattached
/// handle stays an honest absence rather than a fabricated state.
async fn remote_tool_item(ctx: &ApiContext) -> IntegrationStatus {
    let Some(readiness) = ctx.remote_tool_readiness() else {
        return IntegrationStatus::disabled(
            "remote_tool",
            "Remote tool",
            "no runtime observability handle is assembled for remote tool",
        );
    };
    let state = readiness.read().await.clone();
    from_readiness(
        "remote_tool",
        "Remote tool",
        state.enabled,
        state.ready,
        false,
        state.reason.clone(),
        || {
            format!(
                "{} remote tools registered ({})",
                state.registered, state.transport
            )
        },
        "remote tools are disabled",
        "",
        "enabled but degraded: continuing with local tools only",
    )
}

/// Global verdict, ordered by severity so the first true condition explains
/// the deployment's worst state. Plugin backends join the degraded branch by
/// name; a plugin backend that cannot serve tools is a live operational
/// problem, unlike an empty list which simply means nothing is declared.
fn summarize(
    items: &[IntegrationStatus],
    plugin_backends: &[wf_integration::PluginBackendStatus],
) -> String {
    if let Some(blocking) = items.iter().find(|item| item.blocking) {
        return format!("startup is blocked by {} ({})", blocking.name, blocking.id);
    }
    let mut degraded: Vec<String> = items
        .iter()
        .filter(|item| item.degraded)
        .map(|item| item.name.to_string())
        .collect();
    for backend in plugin_backends.iter().filter(|backend| !backend.running) {
        degraded.push(format!("plugin backend {}", backend.backend));
    }
    if !degraded.is_empty() {
        return format!("degraded: {} unavailable", degraded.join(", "));
    }
    "all integrations are ready or intentionally disabled".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use wf_integration::{
        new_browser_readiness, new_readiness, BrowserReadiness, ComputerReadiness,
    };
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;

    fn make_ctx() -> ApiContext {
        ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        )
    }

    #[tokio::test]
    async fn nothing_attached_reports_disabled_not_failure() {
        let ctx = make_ctx();
        let report = integration_status(&ctx).await;
        assert_eq!(report.items.len(), 4);
        assert!(report.items.iter().all(|item| !item.enabled));
        assert!(report.items.iter().all(|item| !item.degraded));
        assert!(report.items.iter().all(|item| !item.blocking));
        assert!(report.summary.contains("disabled"), "{}", report.summary);
    }

    #[tokio::test]
    async fn required_backend_failure_is_blocking() {
        let readiness = new_readiness();
        *readiness.write().await =
            ComputerReadiness::failed("desktop", "HandshakeFailed: timeout").with_required(true);
        let ctx = make_ctx().with_computer_readiness(readiness);

        let report = integration_status(&ctx).await;
        let computer = report
            .items
            .iter()
            .find(|item| item.id == "computer")
            .expect("computer entry");
        assert!(computer.enabled);
        assert!(!computer.ready);
        assert!(computer.blocking);
        assert!(computer.degraded);
        assert!(computer
            .detail
            .as_deref()
            .expect("detail")
            .starts_with("HandshakeFailed"));
        assert!(
            report.summary.contains("blocked"),
            "summary must lead with the blocker: {}",
            report.summary
        );
    }

    #[tokio::test]
    async fn optional_backend_failure_is_degraded_not_blocking() {
        let readiness = new_browser_readiness();
        *readiness.write().await =
            BrowserReadiness::failed("HandshakeFailed: timeout").with_required(false);
        let ctx = make_ctx().with_browser_readiness(readiness);

        let report = integration_status(&ctx).await;
        let browser = report
            .items
            .iter()
            .find(|item| item.id == "browser")
            .expect("browser entry");
        assert!(browser.enabled);
        assert!(!browser.ready);
        assert!(browser.degraded);
        assert!(!browser.blocking);
        assert!(
            report.summary.contains("degraded"),
            "summary must report the degradation: {}",
            report.summary
        );
    }

    #[tokio::test]
    async fn unattached_code_context_reports_disabled() {
        let ctx = make_ctx();
        let report = integration_status(&ctx).await;
        let code = report
            .items
            .iter()
            .find(|item| item.id == "code_context")
            .expect("code context entry");
        assert!(!code.enabled);
        assert!(!code.ready);
        assert!(code.summary.contains("not attached"), "{}", code.summary);
    }

    #[tokio::test]
    async fn remote_tool_reports_the_missing_handle_honestly() {
        let ctx = make_ctx();
        let report = integration_status(&ctx).await;
        let remote = report
            .items
            .iter()
            .find(|item| item.id == "remote_tool")
            .expect("remote tool entry");
        assert!(!remote.enabled);
        assert!(!remote.degraded);
        assert!(remote.summary.contains("handle"), "{}", remote.summary);
    }

    #[tokio::test]
    async fn a_ready_remote_backend_reports_its_surface_and_transport() {
        let readiness = wf_integration::new_remote_tool_readiness();
        *readiness.write().await = wf_integration::RemoteToolReadiness::ready("mcp-http", 12);
        let ctx = make_ctx().with_remote_tool_readiness(readiness);

        let report = integration_status(&ctx).await;
        let remote = report
            .items
            .iter()
            .find(|item| item.id == "remote_tool")
            .expect("remote tool entry");
        assert!(remote.enabled);
        assert!(remote.ready);
        assert!(!remote.degraded);
        assert!(!remote.blocking);
        assert!(remote.summary.contains("12"), "{}", remote.summary);
        assert!(remote.summary.contains("mcp-http"), "{}", remote.summary);
    }

    #[tokio::test]
    async fn a_degraded_remote_backend_names_the_cause_without_blocking() {
        let readiness = wf_integration::new_remote_tool_readiness();
        *readiness.write().await = wf_integration::RemoteToolReadiness::failed(
            "subprocess",
            "ComponentUnavailable: ssh-wrapper missing",
        );
        let ctx = make_ctx().with_remote_tool_readiness(readiness);

        let report = integration_status(&ctx).await;
        let remote = report
            .items
            .iter()
            .find(|item| item.id == "remote_tool")
            .expect("remote tool entry");
        assert!(remote.enabled);
        assert!(!remote.ready);
        assert!(remote.degraded);
        assert!(!remote.blocking, "remote tools never block startup");
        assert!(remote
            .detail
            .as_deref()
            .expect("detail")
            .starts_with("ComponentUnavailable"));
    }

    #[tokio::test]
    async fn ready_backend_reports_the_registered_surface() {
        let readiness = new_readiness();
        *readiness.write().await = ComputerReadiness::ready("desktop", 7);
        let ctx = make_ctx().with_computer_readiness(readiness);

        let report = integration_status(&ctx).await;
        let computer = report
            .items
            .iter()
            .find(|item| item.id == "computer")
            .expect("computer entry");
        assert!(computer.ready);
        assert!(!computer.degraded);
        assert!(computer.summary.contains("7"), "{}", computer.summary);
        assert!(report.summary.contains("ready"), "{}", report.summary);
    }

    #[tokio::test]
    async fn plugin_backends_join_the_report_and_the_verdict() {
        let statuses = wf_integration::new_plugin_backend_statuses();
        statuses.replace(vec![wf_integration::PluginBackendStatus {
            plugin_id: "p1".into(),
            backend: "jira".into(),
            transport: "endpoint".into(),
            endpoint: Some("https://tools.example.com".into()),
            managed: false,
            running: false,
            detail: None,
            tool_prefix: "jira_".into(),
            timeout_ms: 5_000,
            risk_level: None,
        }]);
        let ctx = make_ctx().with_plugin_backends(statuses);

        let report = integration_status(&ctx).await;
        assert_eq!(report.plugin_backends.len(), 1);
        assert!(
            report.summary.contains("plugin backend jira"),
            "a not-running backend must surface in the verdict: {}",
            report.summary
        );
    }

    #[tokio::test]
    async fn unattached_plugin_snapshot_reports_an_empty_list() {
        let ctx = make_ctx();
        let report = integration_status(&ctx).await;
        assert!(report.plugin_backends.is_empty());
        assert!(report.summary.contains("ready"), "{}", report.summary);
    }
}
