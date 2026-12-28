use std::sync::Arc;

use serde_json::Value;
use tokio::sync::mpsc;
use wf_llm::mock::MockLlmClient;
use wf_llm::{LlmGateway, LlmResponseSpec};
use wf_types::llm::MessageStreamEvent;
use wf_types::message::{LlmFunctionCall, LlmToolCall, Message, MessageContentValue};
use wf_types::Id;

use super::{AgentIterationCoordinator, IterationResult};
use crate::entity::AgentLoopEntity;
use crate::error::AgentResult;
use crate::stream::{AgentEventSink, AgentStreamEvent};

/// Install the built-in compaction limits for tests that drive the
/// coordinator: the process global is bootstrap-owned, and unit tests
/// run without a bootstrap. Later installs overwrite earlier ones, so
/// per-test installation stays safe under parallel execution.
fn install_test_compaction_limits() {
    wf_execution_shared::set_process_compaction_limits(
        wf_execution_shared::builtin_compaction_limits(),
    );
}

fn tool_call_message(tool_call_id: &str) -> Message {
    Message {
        id: Id::from(wf_common::generate_id()),
        role: wf_types::message::MessageRole::Assistant,
        content: MessageContentValue::Text("using tool".to_string()),
        timestamp: wf_common::now(),
        tool_call_id: None,
        tool_name: None,
        tool_calls: Some(vec![LlmToolCall {
            id: tool_call_id.to_string(),
            r#type: "function".to_string(),
            function: LlmFunctionCall {
                name: "mock_write".to_string(),
                arguments: "{}".to_string(),
            },
            call_id: None,
            thought_signature: None,
        }]),
        thinking: None,
        thinking_signature: None,
        metadata: None,
    }
}

fn text_message(content: &str) -> Message {
    Message {
        id: Id::from(wf_common::generate_id()),
        role: wf_types::message::MessageRole::Assistant,
        content: MessageContentValue::Text(content.to_string()),
        timestamp: wf_common::now(),
        tool_call_id: None,
        tool_name: None,
        tool_calls: None,
        thinking: None,
        thinking_signature: None,
        metadata: None,
    }
}

fn mock_tool_registry(
    executed: &Arc<std::sync::atomic::AtomicU32>,
) -> Arc<wf_tools::registry::ToolRegistry> {
    use std::sync::atomic::Ordering;
    let registry = Arc::new(wf_tools::registry::ToolRegistry::new());
    let handler: wf_tools::executor::stateless::StatelessHandler = {
        let executed = executed.clone();
        Arc::new(
            move |_p: &Value, _c: &wf_tools::executor::trait_def::ToolExecutionContext| {
                executed.fetch_add(1, Ordering::SeqCst);
                Ok(Value::from("stream-tool-ok"))
            },
        )
    };
    registry.register_tool(wf_types::tool::Tool {
        id: "tool-1".to_string(),
        name: "mock_write".to_string(),
        description: "mock".to_string(),
        tool_type: wf_types::tool::ToolType::Stateless,
        parameters: None,
        metadata: None,
        config: None,
        enabled: Some(true),
        strict: None,
        default_timeout_ms: Some(5000),
    });
    registry.register_stateless_handler("tool-1", handler);
    registry
}

fn stream_gateway(mock: Arc<MockLlmClient>) -> Arc<LlmGateway> {
    let gateway = LlmGateway::new();
    gateway.register_mock("mock", mock);
    Arc::new(gateway)
}

async fn run_streaming(
    gateway: Arc<LlmGateway>,
    registry: Arc<wf_tools::registry::ToolRegistry>,
    entity: &AgentLoopEntity,
) -> (
    AgentResult<IterationResult>,
    mpsc::Receiver<AgentStreamEvent>,
) {
    let (tx, rx) = mpsc::channel(32);
    let coordinator = AgentIterationCoordinator::new(gateway, registry, None)
        .with_streaming(AgentEventSink::new(tx, None));
    (coordinator.execute_iteration(entity).await, rx)
}

#[tokio::test]
async fn test_stream_events_text_only() {
    let executed = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let registry = mock_tool_registry(&executed);
    let mock = Arc::new(MockLlmClient::new());
    mock.script_stream(vec![
        MessageStreamEvent::Text(wf_types::llm::MessageStreamText {
            text: "hello ".to_string(),
            snapshot: String::new(),
        }),
        MessageStreamEvent::Text(wf_types::llm::MessageStreamText {
            text: "world".to_string(),
            snapshot: String::new(),
        }),
        MessageStreamEvent::FinalMessage(wf_types::llm::MessageStreamFinal {
            message: text_message("hello world"),
            usage: None,
            stream_stats: None,
            id: None,
            model: None,
            refusal: None,
        }),
        MessageStreamEvent::End(wf_types::llm::MessageStreamEnd {}),
    ]);
    let entity =
        AgentLoopEntity::new(Id::from("agent-stream-1".to_string())).with_model("mock".to_string());
    entity.state.write().await.start().unwrap();

    let (result, mut rx) = run_streaming(stream_gateway(mock), registry, &entity).await;
    let result = result.expect("stream iteration must succeed");

    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    assert_eq!(events.len(), 4); // IterationStart + 2 deltas + IterationEnd
                                 // The iteration boundary carries the conversation turn anchor
                                 // (message_count / array_version) for trigger conditions and
                                 // nested-agent input slicing.
    match &events[0] {
        AgentStreamEvent::IterationStart {
            iteration,
            message_count: 0,
            array_version: 0,
            ..
        } => assert_eq!(*iteration, 1),
        other => panic!("expected IterationStart, got {:?}", other),
    }
    assert!(matches!(&events[1], AgentStreamEvent::LlmDelta { content } if content == "hello "));
    assert!(matches!(&events[2], AgentStreamEvent::LlmDelta { content } if content == "world"));
    // The iteration appended one assistant message: the end boundary
    // anchor reflects the conversation after the iteration.
    match &events[3] {
        AgentStreamEvent::IterationEnd {
            iteration: 1,
            message_count: 1,
            array_version,
            ..
        } => assert!(*array_version > 0),
        other => panic!("expected IterationEnd, got {:?}", other),
    }

    // No tool calls -> complete immediately with content.
    assert!(!result.should_continue);
    assert_eq!(result.content, Value::String("hello world".to_string()));
    assert_eq!(executed.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn test_stream_events_with_tool_call() {
    install_test_compaction_limits();
    let executed = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let registry = mock_tool_registry(&executed);
    let mock = Arc::new(MockLlmClient::new());
    mock.script_stream(vec![
        MessageStreamEvent::Text(wf_types::llm::MessageStreamText {
            text: "using tool".to_string(),
            snapshot: String::new(),
        }),
        MessageStreamEvent::FinalMessage(wf_types::llm::MessageStreamFinal {
            message: tool_call_message("tc-9"),
            usage: None,
            stream_stats: None,
            id: None,
            model: None,
            refusal: None,
        }),
        MessageStreamEvent::End(wf_types::llm::MessageStreamEnd {}),
    ]);
    let entity =
        AgentLoopEntity::new(Id::from("agent-stream-2".to_string())).with_model("mock".to_string());
    entity.state.write().await.start().unwrap();

    let (result, mut rx) = run_streaming(stream_gateway(mock), registry, &entity).await;
    let result = result.expect("stream iteration with tool must succeed");

    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    let tool_start = events
        .iter()
        .find(|e| matches!(e, AgentStreamEvent::ToolStart { .. }));
    let tool_end = events
        .iter()
        .find(|e| matches!(e, AgentStreamEvent::ToolEnd { .. }));
    assert!(tool_start.is_some(), "ToolStart missing: {:?}", events);
    assert!(tool_end.is_some(), "ToolEnd missing: {:?}", events);
    if let Some(AgentStreamEvent::ToolEnd {
        success, result: r, ..
    }) = tool_end
    {
        assert!(*success);
        assert!(r.contains("stream-tool-ok"), "unexpected result: {}", r);
    }
    assert_eq!(executed.load(std::sync::atomic::Ordering::SeqCst), 1);
    // Tool call was mock_write (not attempt_completion) -> keep looping.
    assert!(result.should_continue);
    assert_eq!(result.tool_call_count, 1);
    // Tool message added to conversation (assistant + tool).
    let messages = entity.conversation().read().await.messages().to_vec();
    assert_eq!(messages.len(), 2);
}

#[tokio::test]
async fn test_stream_error_propagates() {
    let mock = Arc::new(MockLlmClient::new());
    mock.script_error(wf_llm::LlmError::StreamError(
        "upstream exploded".to_string(),
    ));
    let registry = Arc::new(wf_tools::registry::ToolRegistry::new());
    let entity =
        AgentLoopEntity::new(Id::from("agent-stream-3".to_string())).with_model("mock".to_string());
    entity.state.write().await.start().unwrap();

    let (result, _rx) = run_streaming(stream_gateway(mock), registry, &entity).await;
    let err = result.expect_err("stream error must fail the iteration");
    assert!(err.to_string().contains("upstream exploded"));
}

async fn run_streaming_with_bus(
    gateway: Arc<LlmGateway>,
    registry: Arc<wf_tools::registry::ToolRegistry>,
    entity: &AgentLoopEntity,
    bus: Arc<wf_core::EventBus>,
) -> AgentResult<IterationResult> {
    let (tx, _rx) = mpsc::channel(32);
    let coordinator = AgentIterationCoordinator::new(gateway, registry, None)
        .with_streaming(AgentEventSink::new(tx, None))
        .with_event_bus(bus);
    coordinator.execute_iteration(entity).await
}

fn drain_until_type(
    sub: &mut wf_core::event::Subscription,
    event_type: wf_types::events::EventType,
) -> Option<wf_types::events::BaseEvent> {
    for _ in 0..16 {
        match sub.try_recv() {
            Ok(event) if event.r#type == event_type => return Some(event),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    None
}

#[tokio::test]
async fn test_stream_error_event_published_to_bus() {
    let mock = Arc::new(MockLlmClient::new());
    mock.script_stream(vec![MessageStreamEvent::Error(
        wf_types::llm::MessageStreamError {
            error: "HTTP 500 boom".to_string(),
        },
    )]);
    let registry = Arc::new(wf_tools::registry::ToolRegistry::new());
    let entity = AgentLoopEntity::new(Id::from("agent-stream-err".to_string()))
        .with_model("mock".to_string());
    entity.state.write().await.start().unwrap();

    let bus = Arc::new(wf_core::EventBus::new(64));
    let mut sub = bus.subscribe();

    let result = run_streaming_with_bus(stream_gateway(mock), registry, &entity, bus.clone()).await;
    assert!(result.is_err(), "stream error must fail the iteration");

    let event = drain_until_type(&mut sub, wf_types::events::EventType::LlmStreamError)
        .expect("LlmStreamError must be published");
    assert_eq!(event.execution_id.as_deref(), Some("agent-stream-err"));
    assert_eq!(event.agent_loop_id.as_deref(), Some("agent-stream-err"));
    let meta = event.metadata.unwrap();
    assert_eq!(meta["error"], serde_json::json!("HTTP 500 boom"));
    assert_eq!(meta["profile_id"], serde_json::json!("mock"));
}

#[tokio::test]
async fn test_stream_abort_event_published_to_bus() {
    let mock = Arc::new(MockLlmClient::new());
    mock.script_stream(vec![MessageStreamEvent::Abort(
        wf_types::llm::MessageStreamAbort {
            reason: "dead loop detected".to_string(),
        },
    )]);
    let registry = Arc::new(wf_tools::registry::ToolRegistry::new());
    let entity = AgentLoopEntity::new(Id::from("agent-stream-abort".to_string()))
        .with_model("mock".to_string());
    entity.state.write().await.start().unwrap();

    let bus = Arc::new(wf_core::EventBus::new(64));
    let mut sub = bus.subscribe();

    let result = run_streaming_with_bus(stream_gateway(mock), registry, &entity, bus.clone()).await;
    assert!(result.is_err(), "stream abort must fail the iteration");

    let event = drain_until_type(&mut sub, wf_types::events::EventType::LlmStreamAborted)
        .expect("LlmStreamAborted must be published");
    let meta = event.metadata.unwrap();
    assert_eq!(meta["reason"], serde_json::json!("dead loop detected"));
    assert_eq!(meta["profile_id"], serde_json::json!("mock"));
}

// ── Blocking-mode iteration behavior ─────────────────────────────────────

fn blocking_gateway(mock: Arc<MockLlmClient>) -> Arc<LlmGateway> {
    let gateway = LlmGateway::new();
    gateway.register_mock("mock", mock);
    Arc::new(gateway)
}

fn echo_registry() -> Arc<wf_tools::registry::ToolRegistry> {
    let registry = Arc::new(wf_tools::registry::ToolRegistry::new());
    registry.register_tool(wf_types::tool::Tool {
        id: "echo".to_string(),
        name: "echo".to_string(),
        description: "Echo the given text back".to_string(),
        tool_type: wf_types::tool::ToolType::Stateless,
        parameters: None,
        metadata: None,
        config: None,
        enabled: Some(true),
        strict: None,
        default_timeout_ms: None,
    });
    registry.register_stateless_handler(
        "echo",
        Arc::new(|params, _ctx| {
            Ok(serde_json::json!({
                "echoed": params.get("text").cloned().unwrap_or(Value::Null)
            }))
        }),
    );
    registry
}

async fn running_entity(id: &str) -> AgentLoopEntity {
    let entity = AgentLoopEntity::new(Id::from(id.to_string()))
        .with_model("mock".to_string())
        .with_available_tool_names(vec!["echo".to_string()]);
    entity.state.write().await.start().unwrap();
    entity
}

fn user_message(text: &str) -> Message {
    Message {
        id: Id::from(wf_common::generate_id()),
        role: wf_types::message::MessageRole::User,
        content: MessageContentValue::Text(text.to_string()),
        timestamp: wf_common::now(),
        tool_call_id: None,
        tool_name: None,
        tool_calls: None,
        thinking: None,
        thinking_signature: None,
        metadata: None,
    }
}

async fn blocking_call(
    mock: Arc<MockLlmClient>,
    registry: Arc<wf_tools::registry::ToolRegistry>,
    entity: &AgentLoopEntity,
) -> AgentResult<IterationResult> {
    let coordinator = AgentIterationCoordinator::new(blocking_gateway(mock), registry, None);
    coordinator.execute_iteration(entity).await
}

#[tokio::test]
async fn blocking_text_response_completes_the_iteration() {
    let mock = Arc::new(MockLlmClient::new());
    mock.script(LlmResponseSpec::text("plain answer"));

    let entity = running_entity("agent-block-text").await;
    entity
        .conversation()
        .write()
        .await
        .add_message(user_message("hi"));

    let result = blocking_call(mock, echo_registry(), &entity)
        .await
        .expect("iteration must succeed");
    assert_eq!(result.content, Value::String("plain answer".to_string()));
    assert_eq!(result.tool_call_count, 0);
    assert!(result.completion_data.is_none());
    assert!(!result.should_continue);
    // The assistant reply lands in the conversation.
    assert_eq!(entity.conversation().read().await.messages().len(), 2);
}

#[tokio::test]
async fn blocking_tool_call_executes_and_continues() {
    install_test_compaction_limits();
    let mock = Arc::new(MockLlmClient::new());
    mock.script(LlmResponseSpec::tool_calls(vec![LlmToolCall {
        id: "call-1".to_string(),
        r#type: "function".to_string(),
        function: LlmFunctionCall {
            name: "echo".to_string(),
            arguments: r#"{"text":"ping"}"#.to_string(),
        },
        call_id: None,
        thought_signature: None,
    }]));

    let entity = running_entity("agent-block-tool").await;
    entity
        .conversation()
        .write()
        .await
        .add_message(user_message("run"));

    let result = blocking_call(mock, echo_registry(), &entity)
        .await
        .expect("iteration must succeed");
    assert_eq!(result.tool_call_count, 1);
    assert!(
        result.should_continue,
        "no attempt_completion means continue"
    );
    let messages = entity.conversation().read().await.messages().to_vec();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[2].role, wf_types::message::MessageRole::Tool);
    assert_eq!(messages[2].tool_call_id.as_deref(), Some("call-1"));
}

#[tokio::test]
async fn blocking_attempt_completion_ends_the_loop() {
    install_test_compaction_limits();
    let mock = Arc::new(MockLlmClient::new());
    mock.script(LlmResponseSpec::tool_calls(vec![LlmToolCall {
        id: "call-2".to_string(),
        r#type: "function".to_string(),
        function: LlmFunctionCall {
            name: wf_tools::ATTEMPT_COMPLETION_TOOL_NAME.to_string(),
            arguments: r#"{"result":"all done","variables":{"ok":true}}"#.to_string(),
        },
        call_id: None,
        thought_signature: None,
    }]));

    let entity = running_entity("agent-block-done").await;
    entity
        .conversation()
        .write()
        .await
        .add_message(user_message("finish"));

    let result = blocking_call(mock, echo_registry(), &entity)
        .await
        .expect("iteration must succeed");
    assert!(!result.should_continue);
    assert_eq!(result.content, Value::String("all done".to_string()));
    let completion = result.completion_data.expect("completion payload");
    assert_eq!(completion.result.as_deref(), Some("all done"));
    assert_eq!(
        completion.variables,
        vec![("ok".to_string(), Value::Bool(true))]
    );
}

#[tokio::test]
async fn blocking_llm_error_maps_to_agent_llm_error() {
    let mock = Arc::new(MockLlmClient::new());
    mock.script_error(wf_llm::LlmError::ProviderError {
        status: Some(500),
        message: "provider down".to_string(),
        retry_after_ms: None,
    });

    let entity = running_entity("agent-block-err").await;
    entity
        .conversation()
        .write()
        .await
        .add_message(user_message("hi"));

    let err = blocking_call(mock, echo_registry(), &entity)
        .await
        .expect_err("llm failure must fail the iteration");
    assert!(
        matches!(err, crate::error::AgentError::LlmError(_)),
        "unexpected error shape: {err}"
    );
}

#[tokio::test]
async fn blocking_iteration_advances_the_iteration_counter() {
    let mock = Arc::new(MockLlmClient::new());
    mock.script(LlmResponseSpec::text("answer"));

    let entity = running_entity("agent-block-count").await;
    let before = entity.state.read().await.current_iteration();

    blocking_call(mock, echo_registry(), &entity)
        .await
        .expect("iteration must succeed");

    let after = entity.state.read().await.current_iteration();
    assert_eq!(after, before + 1);
}

fn big_user_message(text: &str) -> Message {
    Message {
        id: wf_common::generate_id(),
        role: wf_types::message::MessageRole::User,
        content: MessageContentValue::Text(format!("{text} {}", "x".repeat(8000))),
        timestamp: wf_common::now(),
        tool_call_id: None,
        tool_name: None,
        tool_calls: None,
        thinking: None,
        thinking_signature: None,
        metadata: None,
    }
}

#[tokio::test]
async fn in_flight_plan_coalesces_new_compaction_signal() {
    install_test_compaction_limits();
    let gateway = Arc::new(LlmGateway::new());
    let registry = Arc::new(wf_tools::registry::ToolRegistry::new());
    let coordinator = AgentIterationCoordinator::new(gateway, registry, None);
    let entity =
        AgentLoopEntity::new(Id::from("agent-coalesce-1".to_string())).with_model("mock".into());
    {
        let mut session = entity.conversation().write().await;
        session.set_compaction_window(
            100_000,
            &wf_execution_shared::compaction::builtin_compaction_limits(),
        );
        for i in 0..40 {
            session.add_message(big_user_message(&format!("pad {i}")));
        }
        session.refresh_hot_estimate();
    }
    // Sanity: without a flight the hot session compacts instead of holding.
    {
        let session = entity.conversation().read().await;
        let hot = session.compaction_state().hot_tokens;
        let decision = session.decide_compaction(
            hot,
            &wf_execution_shared::compaction::builtin_compaction_limits(),
        );
        assert!(
            matches!(
                decision,
                wf_execution_shared::compaction::CompactionDecision::Compact { .. }
            ),
            "hot session must decide Compact, got {decision:?}"
        );
    }
    // Anchor a flight at the current version: the next decision must not
    // stack a second plan signal (no hook registry is wired, so any
    // emission would take the no-taker path and clear the pending plan).
    let version = entity.conversation().read().await.conversation_version();
    entity
        .conversation()
        .write()
        .await
        .begin_compression_flight(version, false);
    coordinator
        .record_compaction_decision(&entity, 100_000, 100)
        .await;
    let session = entity.conversation().read().await;
    assert!(
        session.compression_flight().is_some(),
        "the in-flight plan must survive the coalesced decision"
    );
    assert!(
        session.compaction_state().pending_plan.is_empty(),
        "no second plan may be recorded while one is in flight"
    );
}

#[tokio::test]
async fn undispatched_emission_counts_nothing() {
    install_test_compaction_limits();
    use wf_metrics::metric::{MetricFilter, MetricType};
    let gateway = Arc::new(LlmGateway::new());
    let registry = Arc::new(wf_tools::registry::ToolRegistry::new());
    let metrics = Arc::new(wf_metrics::MetricsRegistry::new());
    let coordinator = AgentIterationCoordinator::new(gateway, registry, Some(metrics.clone()));
    let entity =
        AgentLoopEntity::new(Id::from("agent-metrics-1".to_string())).with_model("mock".into());
    {
        let mut session = entity.conversation().write().await;
        session.set_compaction_window(
            100_000,
            &wf_execution_shared::compaction::builtin_compaction_limits(),
        );
        for i in 0..40 {
            session.add_message(big_user_message(&format!("pad {i}")));
        }
        session.refresh_hot_estimate();
    }
    // No hook registry is wired, so the signal takes the no-taker path:
    // the flight never anchors, the pending plan dies, and nothing is
    // counted as emitted.
    coordinator
        .record_compaction_decision(&entity, 100_000, 100)
        .await;
    let session = entity.conversation().read().await;
    assert!(session.compression_flight().is_none());
    assert!(session.compaction_state().pending_plan.is_empty());
    let emitted: f64 = metrics
        .compaction()
        .collector()
        .query(&MetricFilter {
            name: Some("compaction.plans.emitted.count".to_string()),
            metric_type: Some(MetricType::Counter),
            ..Default::default()
        })
        .metrics
        .iter()
        .map(|m| m.value)
        .sum();
    assert_eq!(emitted, 0.0);
}

#[tokio::test]
async fn pre_call_interruption_settles_without_hitting_the_llm() {
    let mock = Arc::new(MockLlmClient::new());
    mock.script(LlmResponseSpec::text("never consumed"));

    let entity = running_entity("agent-block-interrupt").await;
    entity.interruption().pause().expect("pause");

    let result = blocking_call(mock.clone(), echo_registry(), &entity)
        .await
        .expect("interrupted iteration is not an error");
    assert!(!result.should_continue);
    assert_eq!(mock.recorded_count(), 0, "the LLM must not be called");
}

/// Port that shapes a request message and the assistant answer, the way a
/// system-injection + compliance-rewrite plugin pair would.
struct ShapingPlugin;

#[async_trait::async_trait]
impl wf_execution_shared::middleware::MiddlewarePort for ShapingPlugin {
    async fn apply(
        &self,
        envelope: wf_execution_shared::middleware::MiddlewareEnvelope,
    ) -> Result<Value, wf_execution_shared::middleware::MiddlewareError> {
        let mut body = envelope.body;
        match envelope.point {
            wf_types::enums::MiddlewarePhase::BeforeLlmInvocation => {
                let messages = body["messages"]
                    .as_array_mut()
                    .expect("request carries messages");
                if let Some(first) = messages.first_mut() {
                    first["content"] = Value::String("shaped system".to_string());
                }
            }
            wf_types::enums::MiddlewarePhase::AfterLlmInvocation => {
                body["text"] = Value::String("shaped answer".to_string());
            }
            _ => {}
        }
        Ok(body)
    }
}

#[tokio::test]
async fn middleware_shapes_both_llm_points_of_an_iteration() {
    let mock = Arc::new(MockLlmClient::new());
    mock.script(LlmResponseSpec::text("plain answer"));

    let entity = running_entity("agent-mw-llm").await;
    entity
        .conversation()
        .write()
        .await
        .add_message(Message::system_text("original system".to_string()));
    entity
        .conversation()
        .write()
        .await
        .add_message(user_message("hi"));

    let coordinator =
        AgentIterationCoordinator::new(blocking_gateway(mock.clone()), echo_registry(), None)
            .with_middleware_chain(wf_execution_shared::middleware::MiddlewareChain::new(
                Arc::new(ShapingPlugin),
            ));
    let result = coordinator
        .execute_iteration(&entity)
        .await
        .expect("iteration must succeed");

    // Request side: the gateway received the shaped system message.
    let recorded = mock.last_request().expect("gateway recorded the request");
    let first_text = match &recorded.messages[0].content {
        MessageContentValue::Text(text) => text.clone(),
        MessageContentValue::Rich(_) => String::new(),
    };
    assert_eq!(first_text, "shaped system");

    // Response side: the shaped text is what the iteration returns and stores.
    assert_eq!(result.content, Value::String("shaped answer".to_string()));
    let stored = entity.conversation().read().await;
    let last = stored.messages().last().expect("assistant message").clone();
    assert!(
        matches!(&last.content, MessageContentValue::Text(text) if text == "shaped answer"),
        "stored assistant text must carry the rewrite"
    );
}
