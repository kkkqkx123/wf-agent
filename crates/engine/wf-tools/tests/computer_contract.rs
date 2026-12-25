//! Contract tests for the computer-use integration against a stub desktop
//! driver speaking minimal JSON-RPC over newline-delimited stdin/stdout.
//!
//! These pin the parts a real driver would otherwise hide until deployment:
//! the catalogue is discovered rather than assumed, the session is injected by
//! the adapter, screenshots survive into the model-visible message, and a
//! failure keeps its stable class instead of collapsing into "tool error".

use std::path::PathBuf;
use std::sync::Arc;

use wf_tools::mcp::connection::{McpConnectionManager, McpServerRegistry};
use wf_tools::predefined::computer::{register_computer_tools, ComputerDriver};
use wf_tools::registry::ToolRegistry;
use wf_tools::tool_output::message_from_execution;
use wf_types::message::{MessageContent, MessageContentValue};
use wf_types::tool::execution::ToolExecutionResult;
use wf_types::tool::mcp_connection::{
    McpServerConfig, McpServerConfigBase, McpServerLifecycle, McpStdioConfig,
};
use wf_types::tool::{ToolExecutionOptions, ToolExposure, ToolRiskLevel};

use wf_tools::executor::trait_def::ToolExecutionContext;

/// Stub driver. Every response is chosen by the tool name in the request line,
/// and the click response reports whether the adapter injected a session.
///
/// The annotations are the ones cua-driver 0.74.2 really advertises, copied by
/// hand: `click` is destructive and not idempotent, `get_window_state` claims
/// read-only but is not idempotent, `end_session` is destructive. A stub that
/// describes a friendlier driver than the real one lets the policy table drift
/// without a single test going red, which is how the risk ladder flattened the
/// first time.
const STUB_DRIVER: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id"[[:space:]]*:[[:space:]]*\("[^"]*"\|[0-9][0-9]*\).*/\1/p')
  case "$line" in
    *"\"method\":\"server/discover\""*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"Method not found"}}\n' "$id"
      ;;
    *"\"method\":\"initialize\""*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"stub-driver","version":"0.0.1"}}}\n' "$id"
      ;;
    *"\"method\":\"tools/list\""*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[%s]}}\n' "$id" '{"name":"start_session","description":"Start a session.","inputSchema":{"type":"object","properties":{"session":{"type":"string"}}},"annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}},{"name":"get_session","description":"Read session state.","inputSchema":{"type":"object","properties":{"session":{"type":"string"}}},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}},{"name":"click","description":"Click a target.","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"target":{"type":"object"}},"required":["target"]},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":true}},{"name":"get_window_state","description":"Observe a window.","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer"},"window_id":{"type":"integer"}},"required":["pid","window_id"]},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false}},{"name":"list_windows","description":"List windows.","inputSchema":{"type":"object","properties":{"session":{"type":"string"}}},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}},{"name":"end_session","description":"End a session.","inputSchema":{"type":"object","properties":{"session":{"type":"string"}}},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":true,"openWorldHint":false}}'
      ;;
    *"\"method\":\"tools/call\""*)
      case "$line" in
        *'"name":"start_session"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"Session started."}],"structuredContent":{"session":"started"}}}\n' "$id"
          ;;
        *'"name":"get_session"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"Session is active."}],"structuredContent":{"idle_ms":0}}}\n' "$id"
          ;;
        *'"name":"click"'*)
          case "$line" in
            *'"session":"wf-'*) note="session-injected" ;;
            *) note="session-missing" ;;
          esac
          printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"Clicked (%s)."},{"type":"image","mimeType":"image/png","data":"iVBORw0KGgoAAAANSUhEUg=="}],"isError":false,"structuredContent":{"effect":"confirmed","route":"accessibility","delivery":{"mode":"background"},"summary":"Clicked."}}}\n' "$id" "$note"
          ;;
        *'"name":"get_window_state"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"element_token is stale; call get_window_state again"}],"isError":true,"structuredContent":{"code":"capture_expired"}}}\n' "$id"
          ;;
        *'"name":"end_session"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"Session ended."}]}}\n' "$id"
          ;;
        *)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"unknown tool"}],"isError":true}}\n' "$id"
          ;;
      esac
      ;;
    *"\"method\":\"resources/list\""*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resources":[]}}\n' "$id"
      ;;
    *"\"method\":\"resources/templates/list\""*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resourceTemplates":[]}}\n' "$id"
      ;;
  esac
done
"#;

fn write_stub(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wf-computer-{}-{}", std::process::id(), name));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("stub_driver.sh");
    std::fs::write(&path, STUB_DRIVER).expect("write stub");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&path).expect("stat").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod");
    }
    path
}

async fn driver_with_stub(name: &str) -> (ComputerDriver, ToolRegistry, PathBuf) {
    let script = write_stub(name);
    let servers = Arc::new(McpServerRegistry::new());
    let manager = Arc::new(McpConnectionManager::new(servers));
    let config = McpServerConfig::Stdio(McpStdioConfig {
        base: McpServerConfigBase {
            disabled: None,
            timeout: Some(10),
            always_allow: None,
            disabled_tools: None,
            lifecycle: Some(McpServerLifecycle::Eager),
            idle_timeout: None,
            health_check_interval: None,
            expected_catalog_fingerprint: None,
        },
        command: script.to_str().expect("utf8 path").to_string(),
        args: None,
        cwd: None,
        env: None,
    });
    manager
        .connect_server("computer", config)
        .await
        .expect("stub handshake");
    let driver = ComputerDriver::new(
        Arc::clone(&manager),
        "computer",
        wf_integration::ComputerConfig {
            enabled: true,
            ..wf_integration::ComputerConfig::default()
        },
    );
    let registry = ToolRegistry::new();
    let discovered = driver.discover().await.expect("discovery");
    register_computer_tools(&registry, &driver, &discovered);
    (driver, registry, script)
}

async fn run(
    registry: &ToolRegistry,
    tool_id: &str,
    parameters: serde_json::Value,
    execution_id: &str,
) -> ToolExecutionResult {
    registry
        .execute_tool(
            tool_id,
            &parameters,
            &ToolExecutionOptions {
                timeout: None,
                retries: None,
                retry_delay: None,
                exponential_backoff: None,
            },
            &ToolExecutionContext::new(execution_id.to_string()),
        )
        .await
        .expect("tool executes")
}

#[tokio::test]
async fn the_catalogue_comes_from_the_driver() {
    let (_driver, registry, script) = driver_with_stub("catalogue").await;
    // Registered tool ids follow the discovered names, including the merged
    // click tool the driver really exposes.
    assert!(registry.get_tool("computer_click").is_some());
    assert!(registry.get_tool("computer_get_window_state").is_some());
    assert!(registry.get_tool("computer_start_session").is_some());

    let click = registry.get_tool("computer_click").expect("click");
    let metadata = click.metadata.as_ref().expect("metadata");
    // The driver calls `click` destructive. That means "this call has a
    // physical side effect", not "this is a system-level operation": the table
    // keeps it at Execute so the levels above stay meaningful.
    assert_eq!(metadata.risk_level, Some(ToolRiskLevel::Execute));
    assert_eq!(metadata.exposure, Some(ToolExposure::Direct));
    assert!(!click
        .parameters
        .as_ref()
        .expect("parameters")
        .properties
        .contains_key("session"));

    let observe = registry
        .get_tool("computer_get_window_state")
        .expect("observation");
    let metadata = observe.metadata.as_ref().expect("metadata");
    // A driver that says "read-only" must not be able to talk the framework
    // into exposing screen content without a human in the loop.
    assert_eq!(metadata.risk_level, Some(ToolRiskLevel::System));
    let custom = metadata.custom_fields.as_ref().expect("gate marker");
    assert_eq!(
        custom
            .get("requires_manual_gate")
            .and_then(|value| value.as_bool()),
        Some(true)
    );
    // The driver's idempotency hint survives into the registry. It says a
    // click must never be replayed after a lost session, while a listing may.
    let click_custom = click
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.custom_fields.as_ref())
        .expect("click custom fields");
    assert_eq!(
        click_custom
            .get("idempotent")
            .and_then(|value| value.as_bool()),
        Some(false)
    );
    let list_custom = registry
        .get_tool("computer_list_windows")
        .and_then(|tool| tool.metadata.clone())
        .and_then(|metadata| metadata.custom_fields)
        .expect("list_windows custom fields");
    assert_eq!(
        list_custom
            .get("idempotent")
            .and_then(|value| value.as_bool()),
        Some(true)
    );

    // `end_session` is destructive to the driver because it tears down UI
    // state, which is not data loss and not a reason to gate every call. The
    // session tools are exempt from the merge, so it stays readable and open.
    let end = registry
        .get_tool("computer_end_session")
        .expect("end_session");
    let metadata = end.metadata.as_ref().expect("metadata");
    assert_eq!(metadata.risk_level, Some(ToolRiskLevel::ReadOnly));
    assert_eq!(metadata.exposure, Some(ToolExposure::Direct));
    assert_eq!(
        metadata
            .custom_fields
            .as_ref()
            .and_then(|custom| custom.get("requires_manual_gate"))
            .and_then(|value| value.as_bool()),
        None,
        "ending a session must not ask a human"
    );

    let _ = std::fs::remove_dir_all(script.parent().expect("parent"));
}

#[tokio::test]
async fn input_calls_carry_the_adapter_session_and_screenshots() {
    let (_driver, registry, script) = driver_with_stub("session").await;
    let result = run(
        &registry,
        "computer_click",
        serde_json::json!({"target": {"x": 10, "y": 20}}),
        "exec-1",
    )
    .await;
    assert!(result.success, "{:?}", result.error);

    let payload = result.result.as_ref().expect("payload");
    assert_eq!(payload["effect"], "confirmed");
    assert_eq!(payload["unverified"], false);
    let blocks = payload["content"].as_array().expect("blocks");
    assert!(
        blocks.iter().any(|block| block["type"] == "image"),
        "{blocks:?}"
    );

    let message = message_from_execution("call-1", "computer_click", &result);
    let MessageContentValue::Rich(blocks) = message.content else {
        panic!("expected rich content for a screenshot result");
    };
    let text = serde_json::to_string(&blocks).expect("serialize");
    assert!(text.contains("session-injected"), "{text}");
    // The screenshot is nested inside the tool-result block as a data URL, so
    // assert on the serialized shape rather than on the outer enum.
    assert!(text.contains("image_url"), "{text}");
    assert!(text.contains("data:image/png;base64,"), "{text}");
    assert!(blocks
        .iter()
        .any(|block| matches!(block, MessageContent::ToolResult { .. })));

    let _ = std::fs::remove_dir_all(script.parent().expect("parent"));
}

#[tokio::test]
async fn a_stale_capture_keeps_its_failure_class() {
    let (_driver, registry, script) = driver_with_stub("stale").await;
    let result = run(
        &registry,
        "computer_get_window_state",
        serde_json::json!({"pid": 42, "window_id": 7}),
        "exec-2",
    )
    .await;
    assert!(!result.success);
    assert_eq!(result.error_code.as_deref(), Some("tool_reported_failure"));
    let payload = result.result.as_ref().expect("payload kept for the model");
    assert_eq!(payload["driver_code"], "capture_expired");
    let text = payload["error"].as_str().expect("message");
    assert!(text.contains("get_window_state"), "{text}");

    let _ = std::fs::remove_dir_all(script.parent().expect("parent"));
}

#[tokio::test]
async fn a_denied_tool_is_never_registered() {
    let script = write_stub("denied");
    let servers = Arc::new(McpServerRegistry::new());
    let manager = Arc::new(McpConnectionManager::new(servers));
    let config = McpServerConfig::Stdio(McpStdioConfig {
        base: McpServerConfigBase {
            disabled: None,
            timeout: Some(10),
            always_allow: None,
            disabled_tools: None,
            lifecycle: Some(McpServerLifecycle::Eager),
            idle_timeout: None,
            health_check_interval: None,
            expected_catalog_fingerprint: None,
        },
        command: script.to_str().expect("utf8 path").to_string(),
        args: None,
        cwd: None,
        env: None,
    });
    manager
        .connect_server("computer", config)
        .await
        .expect("stub handshake");
    let driver = ComputerDriver::new(
        Arc::clone(&manager),
        "computer",
        wf_integration::ComputerConfig {
            enabled: true,
            deny_tools: vec!["click".to_string()],
            ..wf_integration::ComputerConfig::default()
        },
    );
    let registry = ToolRegistry::new();
    let discovered = driver.discover().await.expect("discovery");
    let registered = register_computer_tools(&registry, &driver, &discovered);
    assert_eq!(registered, discovered.len() - 1);
    assert!(registry.get_tool("computer_click").is_none());
    assert!(registry.get_tool("computer_get_session").is_some());

    let _ = std::fs::remove_dir_all(script.parent().expect("parent"));
}
