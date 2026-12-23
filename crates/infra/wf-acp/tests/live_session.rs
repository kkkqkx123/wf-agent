//! Live wire test: this test binary doubles as a minimal ACP agent
//! (invoked with `--fake-agent`), and the test side drives it through the
//! real connection manager over stdio subprocess transport. The fake
//! agent reads a file back through the client's fs reverse request, so
//! the test also covers permission-free host routing end to end.

use std::path::PathBuf;
use std::sync::Arc;

use agent_client_protocol::v1::schema as v1;
use agent_client_protocol::{Agent, ByteStreams};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};
use tokio_util::sync::CancellationToken;

use wf_acp::host::AcpHost;
use wf_acp::session::{AcpPromptRequest, AcpSessionSelection};
use wf_acp::AcpConnectionManager;
use wf_types::tool::acp_connection::{
    AcpAgentConfig, AcpContentBlock, AcpServerConfigBase, AcpStdioConfig,
};

struct TestHost;

#[async_trait::async_trait]
impl AcpHost for TestHost {
    async fn read_text_file(
        &self,
        path: &PathBuf,
        _line: Option<u32>,
        _limit: Option<u32>,
        _cancel: CancellationToken,
    ) -> Result<String, String> {
        std::fs::read_to_string(path).map_err(|e| e.to_string())
    }
}

async fn run_fake_agent() {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let transport = ByteStreams::new(stdout.compat_write(), stdin.compat());
    let result = Agent
        .v1()
        .on_receive_request(
            async |request: v1::InitializeRequest, responder, _cx| {
                responder.respond(
                    v1::InitializeResponse::new(request.protocol_version)
                        .agent_capabilities(v1::AgentCapabilities::new().load_session(true))
                        .agent_info(v1::Implementation::new("fake-agent", "0.0.1")),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: v1::NewSessionRequest, responder, _cx| {
                responder.respond(v1::NewSessionResponse::new(v1::SessionId::new(
                    "fake-session-1",
                )))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |request: v1::PromptRequest, responder, cx| {
                // The fs reverse request must run off the dispatch loop:
                // awaiting its response inside the handler would deadlock
                // against ordered dispatch.
                tokio::spawn(async move {
                    let prompt_text = request
                        .prompt
                        .iter()
                        .filter_map(|block| match block {
                            v1::ContentBlock::Text(text) => Some(text.text.clone()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    let mut reply = format!("echo: {prompt_text}");
                    let probe_path = std::env::var("FAKE_AGENT_PROBE_FILE").unwrap_or_default();
                    if !probe_path.is_empty() {
                        match cx
                            .send_request(v1::ReadTextFileRequest::new(
                                request.session_id.clone(),
                                probe_path,
                            ))
                            .block_task()
                            .await
                        {
                            Ok(response) => {
                                reply.push_str(" | file: ");
                                reply.push_str(&response.content);
                            }
                            Err(error) => {
                                reply.push_str(&format!(" | file-error: {error}"));
                            }
                        }
                    }
                    let _ = cx.send_notification(v1::SessionNotification::new(
                        request.session_id.clone(),
                        v1::SessionUpdate::AgentMessageChunk(v1::ContentChunk::new(
                            v1::ContentBlock::Text(v1::TextContent::new(reply)),
                        )),
                    ));
                    let _ = responder.respond(v1::PromptResponse::new(v1::StopReason::EndTurn));
                });
                Ok::<(), agent_client_protocol::Error>(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_to(transport)
        .await;
    if let Err(error) = result {
        eprintln!("fake agent ended: {error}");
    }
}

#[tokio::main]
async fn main() {
    if std::env::args().any(|arg| arg == "--fake-agent") {
        run_fake_agent().await;
        return;
    }
    run_test().await;
}

async fn run_test() {
    let root = std::env::temp_dir().join(format!("wf-acp-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create temp root");
    let probe_file = root.join("hello.txt");
    std::fs::write(&probe_file, "hello-from-host").expect("write probe file");

    let exe = std::env::current_exe().expect("current exe path");
    let manager = AcpConnectionManager::new();
    manager
        .register(
            "fake",
            AcpAgentConfig::Stdio(AcpStdioConfig {
                base: AcpServerConfigBase {
                    disabled: None,
                    lifecycle: None,
                    connect_timeout_secs: Some(10),
                    idle_timeout_secs: None,
                    trust: None,
                    protocol_negotiation: None,
                    default_mode: None,
                    default_config_options: None,
                    favorite_config_option_values: None,
                },
                command: exe.display().to_string(),
                args: Some(vec!["--fake-agent".to_string()]),
                cwd: Some(root.display().to_string()),
                env: Some(std::collections::HashMap::from([(
                    "FAKE_AGENT_PROBE_FILE".to_string(),
                    probe_file.display().to_string(),
                )])),
            }),
        )
        .await;

    let snapshot = manager.probe("fake").await.expect("probe succeeds");
    assert_eq!(snapshot.agent_name.as_deref(), Some("fake-agent"));
    assert!(snapshot.supports_load_session);

    let outcome = manager
        .run_prompt(AcpPromptRequest {
            agent_id: "fake".to_string(),
            cwd: root.clone(),
            session: AcpSessionSelection::New,
            content: vec![AcpContentBlock::Text {
                text: "ping".to_string(),
            }],
            host: Arc::new(TestHost),
            events: None,
            cancellation: None,
            timeout: Some(std::time::Duration::from_secs(10)),
            system_prompt: None,
            mode: None,
            config_options: Vec::new(),
            mcp_servers: Vec::new(),
        })
        .await
        .expect("prompt turn succeeds");
    assert_eq!(outcome.session_id, "fake-session-1");
    assert_eq!(outcome.stop_reason, "end_turn");
    assert!(
        outcome.text.contains("echo: ping"),
        "unexpected reply: {}",
        outcome.text
    );
    assert!(
        outcome.text.contains("hello-from-host"),
        "fs reverse request did not round-trip: {}",
        outcome.text
    );

    manager.shutdown().await;
    let _ = std::fs::remove_dir_all(&root);
    println!("live ACP session test passed");
}
