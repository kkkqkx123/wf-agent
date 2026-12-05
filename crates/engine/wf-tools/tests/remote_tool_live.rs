//! Live backend coverage for explicit and proxy remote tools.
//!
//! Ignored by default: needs the same environment as the
//! `wf-integration` live client test (binary, config, connection).
//! Run on devs with:
//!
//! ```sh
//! WF_REMOTE_TOOL_BIN=/data/kkkqkx/ssh-wrapper/target/debug/ssh-wrapper \
//! WF_REMOTE_TOOL_CONFIG=/data/kkkqkx/wf-agent/test-keys/ssh-wrapper-test-config.json \
//! WF_REMOTE_TOOL_CONN=test-loop \
//! cargo test --locked -p wf-tools --test remote_tool_live -- --ignored --nocapture
//! ```

use std::sync::Arc;

use wf_integration::remote_tool::{RemoteToolConfig, SharedRemoteToolClient, SshWrapperClient};
use wf_tools::executor::trait_def::ToolExecutionContext;
use wf_tools::registry::ToolRegistry;

fn live_client() -> SharedRemoteToolClient {
    let binary = std::env::var("WF_REMOTE_TOOL_BIN")
        .expect("WF_REMOTE_TOOL_BIN must point at a built ssh-wrapper binary");
    let config_path = std::env::var("WF_REMOTE_TOOL_CONFIG")
        .expect("WF_REMOTE_TOOL_CONFIG must point at an ssh-wrapper config");
    let connection = std::env::var("WF_REMOTE_TOOL_CONN")
        .expect("WF_REMOTE_TOOL_CONN must name a reachable test connection");
    Arc::new(SshWrapperClient::new(RemoteToolConfig {
        enabled: true,
        binary,
        default_connection: Some(connection),
        config_path: Some(config_path),
        ..RemoteToolConfig::default()
    }))
}

fn context() -> ToolExecutionContext {
    ToolExecutionContext::new("live-1".into())
}

fn options() -> wf_types::tool::ToolExecutionOptions {
    wf_types::tool::ToolExecutionOptions {
        timeout: Some(60_000),
        retries: None,
        retry_delay: None,
        exponential_backoff: None,
    }
}

#[tokio::test]
#[ignore]
async fn live_explicit_remote_exec() {
    let client = live_client();
    let registry = ToolRegistry::new();
    let registered = wf_tools::predefined::remote_tool::register_remote_tools(&registry, &client)
        .await
        .expect("live catalogue registers");
    assert!(registered >= 11);
    let result = registry
        .execute_tool(
            "remote_exec",
            &serde_json::json!({"command": "echo live-explicit"}),
            &options(),
            &context(),
        )
        .await
        .expect("explicit call resolves");
    assert!(result.success, "{:?}", result.error);
    let text = result
        .result
        .map(|value| value.to_string())
        .unwrap_or_default();
    assert!(text.contains("live-explicit"), "{text}");
}

#[tokio::test]
#[ignore]
async fn live_proxy_write_read_roundtrip() {
    let client = live_client();
    let registry = ToolRegistry::new();
    let scratch = format!("/tmp/wf-remote-proxy-live-{}", std::process::id());
    wf_tools::predefined::remote_tool::register_remote_proxy(
        &registry,
        &client,
        Some(scratch.clone()),
        &[],
    );
    for id in ["write_file", "read_file", "execute_command"] {
        registry.register_tool(wf_types::tool::Tool {
            id: id.into(),
            name: id.into(),
            description: id.into(),
            tool_type: wf_types::tool::ToolType::Stateless,
            parameters: None,
            metadata: None,
            config: None,
            enabled: Some(true),
            strict: None,
            default_timeout_ms: None,
        });
    }
    let written = registry
        .execute_tool(
            "write_file",
            &serde_json::json!({"path": "note.txt", "content": "proxy-live"}),
            &options(),
            &context(),
        )
        .await
        .expect("proxy write resolves");
    assert!(written.success, "{:?}", written.error);
    let read = registry
        .execute_tool(
            "read_file",
            &serde_json::json!({"path": "note.txt"}),
            &options(),
            &context(),
        )
        .await
        .expect("proxy read resolves");
    assert!(read.success, "{:?}", read.error);
    let text = read
        .result
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_default();
    assert!(text.contains("proxy-live"), "{text}");
    let cleaned = registry
        .execute_tool(
            "execute_command",
            &serde_json::json!({"command": format!("rm -rf {scratch}")}),
            &options(),
            &context(),
        )
        .await
        .expect("proxy cleanup resolves");
    assert!(cleaned.success, "{:?}", cleaned.error);
}
