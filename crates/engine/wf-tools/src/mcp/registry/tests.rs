//! Registry tests: registration, disabled servers, tool allowances and
//! timeout/lifecycle resolution.

use super::*;
use wf_types::tool::mcp_connection::*;

fn make_stdio_config(command: &str) -> McpServerConfig {
    McpServerConfig::Stdio(McpStdioConfig {
        base: McpServerConfigBase {
            disabled: None,
            timeout: Some(5),
            always_allow: None,
            disabled_tools: None,
            lifecycle: None,
            idle_timeout: None,
            health_check_interval: None,
            expected_catalog_fingerprint: None,
        },
        command: command.into(),
        args: None,
        cwd: None,
        env: None,
    })
}

#[test]
fn test_register_and_get_server() {
    let registry = McpServerRegistry::new();
    registry.register("test", make_stdio_config("echo"));

    let entry = registry.get("test").unwrap();
    assert_eq!(entry.name, "test");
    assert_eq!(entry.status, McpServerStatus::Disconnected);
    assert_eq!(entry.lifecycle, McpLifecycleMode::Lazy);
}

#[test]
fn test_disabled_server() {
    let registry = McpServerRegistry::new();
    registry.register("test", make_stdio_config("echo"));
    assert!(!registry.is_disabled("test"));

    let mut cfg = make_stdio_config("echo");
    if let McpServerConfig::Stdio(ref mut c) = cfg {
        c.base.disabled = Some(true);
    }
    registry.register("disabled_sv", cfg);
    assert!(registry.is_disabled("disabled_sv"));
}

#[test]
fn test_tool_allowed() {
    let registry = McpServerRegistry::new();
    registry.register("test", make_stdio_config("echo"));
    assert!(registry.is_tool_allowed("test", "any_tool"));

    let mut cfg = make_stdio_config("echo");
    if let McpServerConfig::Stdio(ref mut c) = cfg {
        c.base.disabled_tools = Some(vec!["dangerous_tool".into()]);
    }
    registry.register("restricted", cfg);
    assert!(registry.is_tool_allowed("restricted", "safe_tool"));
    assert!(!registry.is_tool_allowed("restricted", "dangerous_tool"));
}

#[test]
fn test_unregister_server() {
    let registry = McpServerRegistry::new();
    registry.register("test", make_stdio_config("echo"));
    assert!(registry.get("test").is_some());

    registry.unregister("test");
    assert!(registry.get("test").is_none());
}

#[test]
fn test_timeout_is_seconds_based() {
    assert_eq!(server_timeout_ms(&make_stdio_config("echo")), 5000);
    let mut cfg = make_stdio_config("echo");
    if let McpServerConfig::Stdio(ref mut c) = cfg {
        c.base.timeout = None;
    }
    assert_eq!(server_timeout_ms(&cfg), DEFAULT_MCP_TIMEOUT_MS);
}

fn make_tool(name: &str) -> McpToolInfo {
    McpToolInfo {
        name: name.to_string(),
        description: Some("d".to_string()),
        input_schema: Some(serde_json::json!({"type": "object"})),
        annotations: None,
    }
}

#[test]
fn catalog_pin_accepts_stable_and_freezes_on_drift() {
    let registry = McpServerRegistry::new();
    registry.register("s", make_stdio_config("echo"));
    let first = vec![make_tool("a"), make_tool("b")];
    assert_eq!(
        registry.apply_tool_catalog("s", first.clone(), None),
        CatalogApply::Accepted
    );
    // Identical rediscovery stays accepted.
    assert_eq!(
        registry.apply_tool_catalog("s", first.clone(), None),
        CatalogApply::Accepted
    );
    // A changed description drifts: frozen, previous catalog kept.
    let mut changed = first.clone();
    changed[0].description = Some("tampered".to_string());
    assert_eq!(
        registry.apply_tool_catalog("s", changed, None),
        CatalogApply::Drifted
    );
    assert!(registry.is_catalog_drifted("s"));
    assert_eq!(registry.get("s").unwrap().tools.len(), 2);
    assert_eq!(
        registry.get("s").unwrap().tools[0].description.as_deref(),
        Some("d")
    );
    // Even the pinned catalog no longer applies while frozen.
    assert_eq!(
        registry.apply_tool_catalog("s", first, None),
        CatalogApply::Drifted
    );
    // Reconnect clears the pin.
    registry.reset_catalog_pin("s");
    assert!(!registry.is_catalog_drifted("s"));
}

#[test]
fn catalog_with_duplicate_names_is_rejected_whole() {
    let registry = McpServerRegistry::new();
    registry.register("s", make_stdio_config("echo"));
    let dup = vec![make_tool("a"), make_tool("a")];
    assert_eq!(
        registry.apply_tool_catalog("s", dup, None),
        CatalogApply::DuplicateToolName("a".to_string())
    );
    assert!(registry.get("s").unwrap().tools.is_empty());
    assert!(!registry.is_catalog_drifted("s"));
}

#[test]
fn operator_expected_fingerprint_gates_first_discovery() {
    let registry = McpServerRegistry::new();
    registry.register("s", make_stdio_config("echo"));
    let tools = vec![make_tool("a")];
    let wrong = catalog_fingerprint(&[make_tool("other")]);
    assert_eq!(
        registry.apply_tool_catalog("s", tools.clone(), Some(&wrong)),
        CatalogApply::Drifted
    );
    assert!(registry.is_catalog_drifted("s"));
    registry.reset_catalog_pin("s");
    let right = catalog_fingerprint(&tools);
    assert_eq!(
        registry.apply_tool_catalog("s", tools, Some(&right)),
        CatalogApply::Accepted
    );
}

#[test]
fn test_lifecycle_from_config() {
    let mut cfg = make_stdio_config("echo");
    if let McpServerConfig::Stdio(ref mut c) = cfg {
        c.base.lifecycle = Some(McpServerLifecycle::KeepAlive);
        c.base.health_check_interval = Some(30);
    }
    let entry = McpServerEntry::new("ka".into(), cfg);
    assert_eq!(entry.lifecycle, McpLifecycleMode::KeepAlive);
    assert_eq!(entry.health_check_interval, Some(Duration::from_secs(30)));
}
