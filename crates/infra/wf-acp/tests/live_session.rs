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

use std::sync::atomic::{AtomicUsize, Ordering};

use wf_acp::host::AcpHost;
use wf_acp::session::{AcpConfigOptionSelection, AcpPromptRequest, AcpSessionSelection};
use wf_acp::AcpConnectionManager;
use wf_types::tool::acp_connection::{
    AcpAgentConfig, AcpConfigValue, AcpContentBlock, AcpMcpServerDecl, AcpServerConfigBase,
    AcpStdioConfig,
};

static MODE_CALLS: AtomicUsize = AtomicUsize::new(0);
static CONFIG_CALLS: AtomicUsize = AtomicUsize::new(0);

fn session_modes() -> v1::SessionModeState {
    v1::SessionModeState::new(
        v1::SessionModeId::new("ask"),
        vec![
            v1::SessionMode::new(v1::SessionModeId::new("ask"), "Ask"),
            v1::SessionMode::new(v1::SessionModeId::new("plan"), "Plan"),
        ],
    )
}

fn session_config_options() -> Vec<v1::SessionConfigOption> {
    vec![v1::SessionConfigOption::select(
        v1::SessionConfigId::new("model"),
        "Model",
        v1::SessionConfigValueId::new("slow"),
        vec![
            v1::SessionConfigSelectOption::new(v1::SessionConfigValueId::new("slow"), "Slow"),
            v1::SessionConfigSelectOption::new(v1::SessionConfigValueId::new("fast"), "Fast"),
        ],
    )]
}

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
                        .agent_capabilities(
                            v1::AgentCapabilities::new()
                                .load_session(true)
                                .session_capabilities(
                                    v1::SessionCapabilities::new()
                                        .options(v1::SessionOptionsCapabilities::new()),
                                ),
                        )
                        .agent_info(v1::Implementation::new("fake-agent", "0.0.1")),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: v1::NewSessionRequest, responder, _cx| {
                responder.respond(
                    v1::NewSessionResponse::new(v1::SessionId::new("fake-session-1"))
                        .modes(session_modes())
                        .config_options(session_config_options()),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: v1::SetSessionModeRequest, responder, _cx| {
                MODE_CALLS.fetch_add(1, Ordering::SeqCst);
                responder.respond(v1::SetSessionModeResponse::new())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: v1::SetSessionConfigOptionRequest, responder, _cx| {
                CONFIG_CALLS.fetch_add(1, Ordering::SeqCst);
                responder.respond(v1::SetSessionConfigOptionResponse::new(
                    session_config_options(),
                ))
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
                    let mut reply = format!(
                        "echo: {prompt_text} | mode:{} config:{}",
                        MODE_CALLS.load(Ordering::SeqCst),
                        CONFIG_CALLS.load(Ordering::SeqCst)
                    );
                    if let Some(rest) = prompt_text.strip_prefix("sleep:") {
                        let ms = rest.trim().parse::<u64>().unwrap_or(0);
                        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                    }
                    let stop_reason = if prompt_text.starts_with("refuse") {
                        v1::StopReason::Refusal
                    } else {
                        v1::StopReason::EndTurn
                    };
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
                    let _ = responder.respond(v1::PromptResponse::new(stop_reason));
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
    let manager = Arc::new(AcpConnectionManager::new());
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

    let mode_new = manager
        .run_prompt(AcpPromptRequest {
            agent_id: "fake".to_string(),
            cwd: root.clone(),
            session: AcpSessionSelection::New,
            content: vec![AcpContentBlock::Text {
                text: "mode".to_string(),
            }],
            host: Arc::new(TestHost),
            events: None,
            cancellation: None,
            timeout: Some(std::time::Duration::from_secs(10)),
            system_prompt: None,
            mode: Some("plan".to_string()),
            config_options: Vec::new(),
            mcp_servers: vec![AcpMcpServerDecl::Http {
                name: "web".to_string(),
                url: "http://127.0.0.1:9/mcp".to_string(),
                headers: None,
            }],
        })
        .await
        .expect("new session with mode");
    assert_eq!(mode_new.current_mode.as_deref(), Some("plan"));
    assert_eq!(mode_new.modes.len(), 2);
    assert!(
        mode_new.text.contains("mode:1 config:0"),
        "new session mode request count: {}",
        mode_new.text
    );
    assert!(
        mode_new
            .capability_gaps
            .iter()
            .any(|gap| gap.contains("web") && gap.contains("http")),
        "expected skipped mcp declaration gap, got {:?}",
        mode_new.capability_gaps
    );

    // Existing continuation with the same mode must not resend SetSessionMode,
    // and the explicit config option is sent once then remembered.
    let existing_first = manager
        .run_prompt(AcpPromptRequest {
            agent_id: "fake".to_string(),
            cwd: root.clone(),
            session: AcpSessionSelection::Existing {
                session_id: "fake-session-1".to_string(),
            },
            content: vec![AcpContentBlock::Text {
                text: "existing-one".to_string(),
            }],
            host: Arc::new(TestHost),
            events: None,
            cancellation: None,
            timeout: Some(std::time::Duration::from_secs(10)),
            system_prompt: None,
            mode: Some("plan".to_string()),
            config_options: vec![AcpConfigOptionSelection {
                config_id: "model".to_string(),
                value: AcpConfigValue::Id("fast".to_string()),
            }],
            mcp_servers: Vec::new(),
        })
        .await
        .expect("existing turn with mode and config");
    assert!(
        existing_first.text.contains("mode:1 config:1"),
        "existing first call request counts: {}",
        existing_first.text
    );
    assert_eq!(existing_first.current_mode.as_deref(), Some("plan"));

    let existing_second = manager
        .run_prompt(AcpPromptRequest {
            agent_id: "fake".to_string(),
            cwd: root.clone(),
            session: AcpSessionSelection::Existing {
                session_id: "fake-session-1".to_string(),
            },
            content: vec![AcpContentBlock::Text {
                text: "existing-two".to_string(),
            }],
            host: Arc::new(TestHost),
            events: None,
            cancellation: None,
            timeout: Some(std::time::Duration::from_secs(10)),
            system_prompt: None,
            mode: Some("plan".to_string()),
            config_options: vec![AcpConfigOptionSelection {
                config_id: "model".to_string(),
                value: AcpConfigValue::Id("fast".to_string()),
            }],
            mcp_servers: Vec::new(),
        })
        .await
        .expect("second existing turn");
    assert!(
        existing_second.text.contains("mode:1 config:1"),
        "existing second call must not resend mode/config: {}",
        existing_second.text
    );

    let refusal = manager
        .run_prompt(AcpPromptRequest {
            agent_id: "fake".to_string(),
            cwd: root.clone(),
            session: AcpSessionSelection::New,
            content: vec![AcpContentBlock::Text {
                text: "refuse this".to_string(),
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
        .expect("refusal is a terminal outcome");
    assert_eq!(refusal.stop_reason, "refusal");

    // Probe while a turn is active: the isolated probe must not disrupt the
    // shared connection or its active turn.
    let active_manager = manager.clone();
    let active_cwd = root.clone();
    let active = tokio::spawn(async move {
        active_manager
            .run_prompt(AcpPromptRequest {
                agent_id: "fake".to_string(),
                cwd: active_cwd,
                session: AcpSessionSelection::New,
                content: vec![AcpContentBlock::Text {
                    text: "sleep:200".to_string(),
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
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let probe_snapshot = manager.probe("fake").await.expect("probe while active");
    assert_eq!(probe_snapshot.agent_name.as_deref(), Some("fake-agent"));
    let active_outcome = active
        .await
        .expect("join active")
        .expect("active turn survives probe");
    assert_eq!(active_outcome.stop_reason, "end_turn");

    // Client cancellation surfaces as a cancelled error.
    let cancel_token = CancellationToken::new();
    let cancel_trigger = cancel_token.clone();
    let cancel_manager = manager.clone();
    let cancel_cwd = root.clone();
    let cancel_handle = tokio::spawn(async move {
        cancel_manager
            .run_prompt(AcpPromptRequest {
                agent_id: "fake".to_string(),
                cwd: cancel_cwd,
                session: AcpSessionSelection::New,
                content: vec![AcpContentBlock::Text {
                    text: "sleep:150".to_string(),
                }],
                host: Arc::new(TestHost),
                events: None,
                cancellation: Some(cancel_token),
                timeout: Some(std::time::Duration::from_secs(10)),
                system_prompt: None,
                mode: None,
                config_options: Vec::new(),
                mcp_servers: Vec::new(),
            })
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    cancel_trigger.cancel();
    let cancel_result = cancel_handle.await.expect("join cancel");
    assert!(
        matches!(cancel_result, Err(wf_acp::AcpError::Cancelled { .. })),
        "expected cancelled error, got {cancel_result:?}"
    );
    tokio::time::sleep(std::time::Duration::from_millis(180)).await;

    // Timeout surfaces as a timeout error and does not retain a session id.
    let timed_out = manager
        .run_prompt(AcpPromptRequest {
            agent_id: "fake".to_string(),
            cwd: root.clone(),
            session: AcpSessionSelection::New,
            content: vec![AcpContentBlock::Text {
                text: "sleep:300".to_string(),
            }],
            host: Arc::new(TestHost),
            events: None,
            cancellation: None,
            timeout: Some(std::time::Duration::from_millis(30)),
            system_prompt: None,
            mode: None,
            config_options: Vec::new(),
            mcp_servers: Vec::new(),
        })
        .await;
    match &timed_out {
        Err(wf_acp::AcpError::Timeout { session_id, .. }) => assert!(
            session_id.as_deref().is_some_and(|id| !id.is_empty()),
            "timeout must retain the created session id, got {timed_out:?}"
        ),
        other => panic!("expected timeout error, got {other:?}"),
    }

    // MCP declarations cannot attach to an existing session; the skip must
    // surface as a capability gap instead of vanishing silently.
    let existing_mcp_gap = manager
        .run_prompt(AcpPromptRequest {
            agent_id: "fake".to_string(),
            cwd: root.clone(),
            session: AcpSessionSelection::Existing {
                session_id: "fake-session-1".to_string(),
            },
            content: vec![AcpContentBlock::Text {
                text: "mcp-gap".to_string(),
            }],
            host: Arc::new(TestHost),
            events: None,
            cancellation: None,
            timeout: Some(std::time::Duration::from_secs(10)),
            system_prompt: None,
            mode: None,
            config_options: Vec::new(),
            mcp_servers: vec![AcpMcpServerDecl::Stdio {
                name: "local".to_string(),
                command: "local-mcp".to_string(),
                args: None,
                env: None,
            }],
        })
        .await
        .expect("existing turn with skipped mcp declaration");
    assert!(
        existing_mcp_gap
            .capability_gaps
            .iter()
            .any(|gap| gap.contains("existing session")),
        "expected existing-session mcp gap, got {:?}",
        existing_mcp_gap.capability_gaps
    );

    // A turn queued behind another turn on the same session observes its
    // own cancellation while waiting for the prompt lock.
    let queued_token = CancellationToken::new();
    let queued_trigger = queued_token.clone();
    let holder_manager = manager.clone();
    let holder_cwd = root.clone();
    let holder = tokio::spawn(async move {
        holder_manager
            .run_prompt(AcpPromptRequest {
                agent_id: "fake".to_string(),
                cwd: holder_cwd,
                session: AcpSessionSelection::Existing {
                    session_id: "fake-session-1".to_string(),
                },
                content: vec![AcpContentBlock::Text {
                    text: "sleep:400".to_string(),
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
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let waiter_manager = manager.clone();
    let waiter_cwd = root.clone();
    let waiter = tokio::spawn(async move {
        waiter_manager
            .run_prompt(AcpPromptRequest {
                agent_id: "fake".to_string(),
                cwd: waiter_cwd,
                session: AcpSessionSelection::Existing {
                    session_id: "fake-session-1".to_string(),
                },
                content: vec![AcpContentBlock::Text {
                    text: "queued".to_string(),
                }],
                host: Arc::new(TestHost),
                events: None,
                cancellation: Some(queued_token),
                timeout: Some(std::time::Duration::from_secs(10)),
                system_prompt: None,
                mode: None,
                config_options: Vec::new(),
                mcp_servers: Vec::new(),
            })
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    queued_trigger.cancel();
    let queued_result = waiter.await.expect("join queued turn");
    assert!(
        matches!(
            &queued_result,
            Err(wf_acp::AcpError::Cancelled {
                session_id: Some(_),
                ..
            })
        ),
        "queued turn must cancel while waiting, got {queued_result:?}"
    );
    let holder_result = holder.await.expect("join holder turn");
    assert!(
        matches!(&holder_result, Ok(outcome) if outcome.stop_reason == "end_turn"),
        "holder turn must complete unaffected, got {holder_result:?}"
    );

    manager.shutdown().await;
    let _ = std::fs::remove_dir_all(&root);
    println!("live ACP session test passed");
}
