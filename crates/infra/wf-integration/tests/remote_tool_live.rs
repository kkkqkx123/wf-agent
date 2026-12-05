//! Live backend roundtrip for the remote-tool client.
//!
//! Ignored by default: needs a real ssh-wrapper binary plus a reachable
//! test connection. Run on devs with:
//!
//! ```sh
//! WF_REMOTE_TOOL_BIN=/data/kkkqkx/ssh-wrapper/target/debug/ssh-wrapper \
//! WF_REMOTE_TOOL_CONFIG=/data/kkkqkx/wf-agent/test-keys/ssh-wrapper-test-config.json \
//! WF_REMOTE_TOOL_CONN=test-loop \
//! cargo test --locked -p wf-integration --test remote_tool_live -- --ignored --nocapture
//! ```

use wf_integration::remote_tool::{RemoteToolConfig, SshWrapperClient};

fn live_client() -> (SshWrapperClient, String) {
    let binary = std::env::var("WF_REMOTE_TOOL_BIN")
        .expect("WF_REMOTE_TOOL_BIN must point at a built ssh-wrapper binary");
    let config_path = std::env::var("WF_REMOTE_TOOL_CONFIG")
        .expect("WF_REMOTE_TOOL_CONFIG must point at an ssh-wrapper config");
    let connection = std::env::var("WF_REMOTE_TOOL_CONN")
        .expect("WF_REMOTE_TOOL_CONN must name a reachable test connection");
    let client = SshWrapperClient::new(RemoteToolConfig {
        enabled: true,
        binary,
        default_connection: Some(connection.clone()),
        config_path: Some(config_path),
        ..RemoteToolConfig::default()
    });
    (client, connection)
}

#[tokio::test]
#[ignore]
async fn live_list_and_exec_roundtrip() {
    let (client, connection) = live_client();
    let specs = client.list_tools().await.expect("list tools");
    assert!(specs.len() >= 11, "expected full tool catalogue");
    assert!(specs.iter().any(|spec| spec.name == "exec"));
    let outcome = client
        .run_tool(
            "exec",
            &serde_json::json!({"command": "echo live-ok"}),
            Some(&connection),
            None,
        )
        .await
        .expect("run exec");
    assert!(outcome.success);
    assert!(outcome.stdout.contains("live-ok"));
}

#[tokio::test]
#[ignore]
async fn live_write_read_roundtrip() {
    let (client, connection) = live_client();
    let scratch = format!("/tmp/wf-remote-live-{}", std::process::id());
    let path = format!("{scratch}/note.txt");
    let prepared = client
        .run_tool(
            "exec",
            &serde_json::json!({"command": format!("mkdir -p {scratch}")}),
            Some(&connection),
            None,
        )
        .await
        .expect("prepare scratch");
    assert!(prepared.success);
    let written = client
        .run_tool(
            "write_file",
            &serde_json::json!({"path": path, "content": "live-bytes"}),
            Some(&connection),
            None,
        )
        .await
        .expect("run write_file");
    assert!(written.success);
    let read = client
        .run_tool(
            "read_file",
            &serde_json::json!({"path": path}),
            Some(&connection),
            None,
        )
        .await
        .expect("run read_file");
    assert!(read.success);
    assert_eq!(
        read.data
            .as_ref()
            .and_then(|data| data.get("content"))
            .and_then(|content| content.as_str()),
        Some("live-bytes")
    );
    let missing = client
        .run_tool(
            "read_file",
            &serde_json::json!({"path": format!("{scratch}/absent.txt")}),
            Some(&connection),
            None,
        )
        .await
        .expect("missing file still decodes");
    assert!(!missing.success);
    assert_eq!(
        missing.error.as_ref().map(|error| error.code.as_str()),
        Some("not_found")
    );
    let cleaned = client
        .run_tool(
            "exec",
            &serde_json::json!({"command": format!("rm -rf {scratch}")}),
            Some(&connection),
            None,
        )
        .await
        .expect("cleanup scratch");
    assert!(cleaned.success);
}
