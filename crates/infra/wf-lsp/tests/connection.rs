//! End-to-end connection test against the scripted fake server:
//! initialize handshake, didOpen -> publishDiagnostics, hover request
//! correlation, and orderly shutdown.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};
use wf_lsp::connection::LspConnection;

fn fake_server() -> (String, Vec<String>) {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fake_lsp_server.py");
    (
        "python3".to_string(),
        vec![script.to_string_lossy().into_owned()],
    )
}

async fn next_notification(
    receiver: &mut tokio::sync::broadcast::Receiver<Value>,
    method: &str,
) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline - tokio::time::Instant::now();
        match tokio::time::timeout(remaining, receiver.recv()).await {
            Ok(Ok(message)) => {
                if message.get("method").and_then(Value::as_str) == Some(method) {
                    return message;
                }
            }
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(_)) | Err(_) => panic!("timed out waiting for {method} notification"),
        }
    }
}

#[tokio::test]
async fn initialize_didopen_hover_shutdown_round_trip() {
    let (command, args) = fake_server();
    let root = std::env::temp_dir();
    let connection = LspConnection::start(&command, &args, &HashMap::new(), &root, None)
        .await
        .expect("fake server spawns");
    let mut notifications = connection.subscribe();

    let init_result = connection
        .initialize(
            &json!({
                "processId": Value::Null,
                "rootUri": "file:///tmp",
                "capabilities": {
                    "general": {"positionEncodings": ["utf-16"]},
                    "textDocument": {"hover": {"contentFormat": ["plaintext"]}}
                }
            }),
            Duration::from_secs(10),
        )
        .await
        .expect("initialize answers");
    assert_eq!(
        init_result["capabilities"]["positionEncoding"],
        json!("utf-16")
    );
    assert!(connection.has_capability("hoverProvider"));
    assert!(!connection.has_capability("definitionProvider"));
    assert_eq!(connection.position_encoding(), "utf-16");

    connection
        .notify(
            "textDocument/didOpen",
            &json!({
                "textDocument": {
                    "uri": "file:///tmp/fake.rs",
                    "languageId": "rust",
                    "version": 1,
                    "text": "bad code"
                }
            }),
        )
        .await
        .expect("didOpen sends");

    let diagnostics =
        next_notification(&mut notifications, "textDocument/publishDiagnostics").await;
    assert_eq!(
        diagnostics["params"]["diagnostics"][0]["message"],
        json!("fake diagnostic")
    );

    let hover = connection
        .request(
            "textDocument/hover",
            &json!({
                "textDocument": {"uri": "file:///tmp/fake.rs"},
                "position": {"line": 0, "character": 1}
            }),
            Duration::from_secs(10),
        )
        .await
        .expect("hover answers");
    assert_eq!(hover["contents"]["value"], json!("fake hover"));

    // Completion then resolve: the item returned by completion is
    // handed back unresolved and must round-trip with enriched data.
    let completion = connection
        .request(
            "textDocument/completion",
            &json!({
                "textDocument": {"uri": "file:///tmp/fake.rs"},
                "position": {"line": 0, "character": 3}
            }),
            Duration::from_secs(10),
        )
        .await
        .expect("completion answers");
    let item = completion["items"][0].clone();
    assert_eq!(item["label"], json!("fake_completion"));
    let resolved = connection
        .request("completionItem/resolve", &item, Duration::from_secs(10))
        .await
        .expect("resolve answers");
    assert_eq!(resolved["detail"], json!("resolved detail"));
    assert_eq!(
        resolved["documentation"]["value"],
        json!("resolved documentation")
    );

    connection.shutdown(Duration::from_secs(5)).await;
    assert!(
        connection.is_exited(),
        "server marked exited after shutdown"
    );
}
