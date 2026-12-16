//! WebSocket endpoint `GET /api/v1/ws`: real-time event streaming over one
//! connection with per-dimension subscriptions.
//!
//! - Server → client: `connection` (welcome), `execution_event`,
//!   `agent_loop_event`, `workflow_event`, `global_event`, `notification`,
//!   `subscribed`, `unsubscribed`, `pong`, `error`
//! - Client → server: `subscribe`, `unsubscribe`, `ping` (JSON text frames)
//!
//! `subscribe` takes one of `executionId`, `agentLoopId`, `workflowId`,
//! `global: true` (every execution event) or `notifications: true` (human
//! facing approval / error / recovery pushes, separated from execution
//! events). Pushes carry metadata only; callers fetch details over REST and
//! reconcile on reconnect with `since`/cursor replay plus one REST pass.
//! The bounded server backlog fills gaps; overflow drops the connection and
//! the client reconnects. The server also sends protocol
//! `Ping` frames every 30s so intermediaries keep the connection alive.
//!
//! Notification semantics (pre-multi-user): pure push, no persistence and no
//! unread tracking. Receipt counts as consumed; offline clients miss pushes
//! and re-sync via REST (`/interactions`, error analysis) on reconnect.
//! Presence (online state) is deferred. Credential is a single-use ticket
//! minted over REST (`POST /api/v1/events/stream-ticket`); the query API key
//! stays only as an explicit fallback when minting is unavailable.
//!
//! Each connection owns an outbound mpsc channel; every subscription spawns a
//! forwarder task on `wf_api::infra::events::subscribe` that exits when the
//! execution reaches a terminal event (the event subscription closes itself),
//! notifying the connection loop so the subscription is removed. Closing the
//! connection aborts all forwarder tasks. Auth: the connection is checked
//! against the auth config using the `api_key` query parameter (browsers
//! cannot set WebSocket headers, so the header path is unavailable here);
//! `/api/v1/ws` is subject to the same auth and rate-limit gates as the REST
//! surface.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::Request;
use axum::response::Response;
use axum::Router;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use wf_api::infra::events::subscribe;
use wf_api::{now, timestamp_to_iso};
use wf_api::{ApiContext, EventSubscriptionOptions};

use crate::middleware::{AuthConfig, CorsConfig};
use crate::router::ApiState;

/// Interval between protocol `Ping` frames keeping the connection alive.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);

static WS_CLIENTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Snapshot of live WebSocket connections for health reporting.
pub(crate) fn ws_transport_stats() -> serde_json::Value {
    serde_json::json!({
        "live": WS_CLIENTS.load(std::sync::atomic::Ordering::SeqCst),
    })
}

/// Messages flowing from subscription forwarder tasks to the connection loop.
enum Outbound {
    /// Serialized JSON text to write to the socket.
    Text(String),
    /// A subscription reached its terminal event and was removed.
    SubEnded(String),
}

/// Route table for the WS endpoint; mounted under `/api/v1` by `router.rs`.
pub(crate) fn routes() -> Router<ApiState> {
    Router::new().route("/ws", axum::routing::get(ws_handler))
}

async fn ws_handler(
    State(state): State<ApiState>,
    ws: WebSocketUpgrade,
    request: Request<Body>,
) -> Response {
    ws.on_upgrade(move |socket| handle_socket(socket, state, request))
}

async fn handle_socket(socket: WebSocket, state: ApiState, request: Request<Body>) {
    if let Err(message) = authenticate_connection(&state.config.auth, &state.config.cors, &request)
    {
        tracing::warn!(target: "wf_server", %message, "websocket connection rejected");
        let mut socket = socket;
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: 4001,
                reason: message.into(),
            })))
            .await;
        return;
    }

    WS_CLIENTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let client_id = format!("ws_{}", wf_api::generate_id());
    let (mut sender, mut receiver) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<Outbound>(256);

    send_text(
        &out_tx,
        &json!({
            "type": "connection",
            "data": {
                "clientId": client_id,
                "message": "Connected to WF Agent Server"
            },
            "timestamp": timestamp_to_iso(now())
        }),
    )
    .await;

    tracing::debug!(target: "wf_server", %client_id, "websocket client connected");

    let mut subscriptions: HashMap<String, tokio::task::JoinHandle<()>> = HashMap::new();
    let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);
    // Skip the immediate first tick; heartbeats start after one interval.
    heartbeat.tick().await;

    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                if sender.send(Message::Ping(Bytes::new())).await.is_err() {
                    break;
                }
            }
            incoming = receiver.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        handle_incoming(
                            text.to_string(),
                            &client_id,
                            &state.ctx,
                            &out_tx,
                            &mut subscriptions,
                        )
                        .await;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(err)) => {
                        tracing::debug!(target: "wf_server", %client_id, error = %err, "websocket read error");
                        break;
                    }
                }
            }
            outgoing = out_rx.recv() => {
                match outgoing {
                    Some(Outbound::Text(text)) => {
                        if sender.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    Some(Outbound::SubEnded(execution_id)) => {
                        subscriptions.remove(&execution_id);
                    }
                    None => break,
                }
            }
        }
    }

    for (key, handle) in subscriptions {
        handle.abort();
        tracing::debug!(target: "wf_server", %client_id, %key, "websocket subscription aborted");
    }
    WS_CLIENTS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    tracing::debug!(target: "wf_server", %client_id, "websocket client disconnected");
}

/// One subscribable dimension: the map key, the event filter, the id field
/// echoed in payloads and the payload type name.
struct SubscriptionTarget {
    key: String,
    options: EventSubscriptionOptions,
    id_field: &'static str,
    id_value: String,
    event_type: &'static str,
}

/// Human-facing notification event types (approvals, errors, recovery).
fn notification_types() -> Vec<wf_types::events::EventType> {
    use wf_types::events::EventType;
    vec![
        EventType::ToolApprovalRequested,
        EventType::ToolApprovalResponded,
        EventType::ToolApprovalFailed,
        EventType::FollowupQuestionRequested,
        EventType::FollowupQuestionResponded,
        EventType::FollowupQuestionFailed,
        EventType::NotificationSent,
        EventType::Error,
        EventType::AgentFailed,
        EventType::WorkflowExecutionFailed,
    ]
}

/// Opaque reconnect token: hex of `{"after": <timestamp>}`.
pub(crate) fn encode_since(after: i64) -> String {
    let json = serde_json::json!({"after": after}).to_string();
    let mut out = String::with_capacity(json.len() * 2);
    for byte in json.as_bytes() {
        out.push(char::from_digit((byte >> 4) as u32, 16).unwrap_or('0'));
        out.push(char::from_digit((byte & 0x0f) as u32, 16).unwrap_or('0'));
    }
    out
}

pub(crate) fn decode_since(token: &str) -> Option<i64> {
    if !token.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(token.len() / 2);
    let chars: Vec<char> = token.chars().collect();
    for pair in chars.chunks(2) {
        let (Some(hi), Some(lo)) = (pair[0].to_digit(16), pair[1].to_digit(16)) else {
            return None;
        };
        bytes.push(((hi << 4) | lo) as u8);
    }
    let json = String::from_utf8(bytes).ok()?;
    serde_json::from_str::<Value>(&json)
        .ok()?
        .get("after")
        .and_then(Value::as_i64)
}

/// SSE reconnect cursor: opaque token first, raw timestamp for compat.
pub(crate) fn decode_sse_since(raw: &str) -> Option<i64> {
    if let Some(after) = decode_since(raw) {
        return Some(after);
    }
    raw.trim().parse::<i64>().ok()
}

fn subscription_target(message: &Value) -> Option<SubscriptionTarget> {
    let non_empty = |field: &str| message[field].as_str().filter(|id| !id.trim().is_empty());
    if let Some(id) = non_empty("executionId") {
        return Some(SubscriptionTarget {
            key: format!("exec:{id}"),
            options: EventSubscriptionOptions::for_execution(id),
            id_field: "executionId",
            id_value: id.to_string(),
            event_type: "execution_event",
        });
    }
    if let Some(id) = non_empty("agentLoopId") {
        return Some(SubscriptionTarget {
            key: format!("loop:{id}"),
            options: EventSubscriptionOptions {
                agent_loop_id: Some(id.to_string()),
                ..Default::default()
            },
            id_field: "agentLoopId",
            id_value: id.to_string(),
            event_type: "agent_loop_event",
        });
    }
    if let Some(id) = non_empty("workflowId") {
        return Some(SubscriptionTarget {
            key: format!("flow:{id}"),
            options: EventSubscriptionOptions {
                workflow_id: Some(id.to_string()),
                ..Default::default()
            },
            id_field: "workflowId",
            id_value: id.to_string(),
            event_type: "workflow_event",
        });
    }
    if message
        .get("global")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Some(SubscriptionTarget {
            key: "global".to_string(),
            options: EventSubscriptionOptions::default(),
            id_field: "global",
            id_value: "all".to_string(),
            event_type: "global_event",
        });
    }
    if message
        .get("notifications")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Some(SubscriptionTarget {
            key: "notifications".to_string(),
            options: EventSubscriptionOptions {
                event_types: Some(notification_types()),
                ..Default::default()
            },
            id_field: "notifications",
            id_value: "human".to_string(),
            event_type: "notification",
        });
    }
    if message
        .get("checkpoint")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        let file_path = message
            .get("filePath")
            .and_then(Value::as_str)
            .map(str::to_string);
        let snapshot_id = message
            .get("snapshotId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let key = match (&file_path, &snapshot_id) {
            (Some(p), Some(s)) => format!("checkpoint:{p}:{s}"),
            (Some(p), None) => format!("checkpoint:{p}"),
            (None, Some(s)) => format!("checkpoint:snapshot:{s}"),
            (None, None) => "checkpoint".to_string(),
        };
        return Some(SubscriptionTarget {
            key,
            options: EventSubscriptionOptions {
                checkpoint_only: true,
                file_path,
                snapshot_id,
                ..Default::default()
            },
            id_field: "checkpoint",
            id_value: "all".to_string(),
            event_type: "checkpoint_event",
        });
    }
    None
}

async fn handle_incoming(
    text: String,
    client_id: &str,
    ctx: &Arc<ApiContext>,
    out_tx: &mpsc::Sender<Outbound>,
    subscriptions: &mut HashMap<String, tokio::task::JoinHandle<()>>,
) {
    let message: Value = match serde_json::from_str(&text) {
        Ok(message) => message,
        Err(_) => {
            send_error(out_tx, "Invalid message format").await;
            return;
        }
    };

    let message_type = message["type"].as_str().unwrap_or_default();

    match message_type {
        "subscribe" => match subscription_target(&message) {
            Some(target) => {
                if subscriptions.contains_key(&target.key) {
                    send_error(out_tx, format!("Already subscribed to [{}]", target.key)).await;
                    return;
                }
                let since = message
                    .get("since")
                    .and_then(Value::as_str)
                    .and_then(decode_since);
                // Replay the retained window first so reconnects do not lose
                // in-window events, then forward live events.
                replay_since(
                    ctx,
                    &target.options,
                    target.id_field,
                    &target.id_value,
                    target.event_type,
                    since,
                    out_tx,
                )
                .await;
                let handle = tokio::spawn(forward_events(
                    Arc::clone(ctx),
                    target.options,
                    target.key.clone(),
                    target.id_field,
                    target.id_value.clone(),
                    target.event_type,
                    out_tx.clone(),
                ));
                subscriptions.insert(target.key.clone(), handle);
                send_text(
                    out_tx,
                    &json!({
                        "type": "subscribed",
                        "data": id_payload(target.id_field, &target.id_value),
                        "timestamp": timestamp_to_iso(now())
                    }),
                )
                .await;
                tracing::debug!(target: "wf_server", %client_id, key = %target.key, "websocket subscribed");
            }
            None => {
                send_error(
                    out_tx,
                    "subscribe requires one of executionId, agentLoopId, workflowId, global, notifications, checkpoint",
                )
                .await;
            }
        },
        "unsubscribe" => match subscription_target(&message) {
            Some(target) => {
                if let Some(handle) = subscriptions.remove(&target.key) {
                    handle.abort();
                }
                send_text(
                    out_tx,
                    &json!({
                        "type": "unsubscribed",
                        "data": id_payload(target.id_field, &target.id_value),
                        "timestamp": timestamp_to_iso(now())
                    }),
                )
                .await;
                tracing::debug!(target: "wf_server", %client_id, key = %target.key, "websocket unsubscribed");
            }
            None => {
                send_error(
                    out_tx,
                    "unsubscribe requires one of executionId, agentLoopId, workflowId, global, notifications",
                )
                .await;
            }
        },
        "ping" => {
            send_text(
                out_tx,
                &json!({
                    "type": "pong",
                    "data": { "timestamp": now() },
                    "timestamp": timestamp_to_iso(now())
                }),
            )
            .await;
        }
        other => {
            send_error(out_tx, format!("Unknown message type: {other}")).await;
        }
    }
}

/// Forward matching events until the subscription closes (terminal event),
/// then report the removal to the connection loop.
async fn forward_events(
    ctx: Arc<ApiContext>,
    options: EventSubscriptionOptions,
    key: String,
    id_field: &'static str,
    id_value: String,
    event_type: &'static str,
    out_tx: mpsc::Sender<Outbound>,
) {
    let mut sub = subscribe(&ctx, options);
    while let Some(event) = sub.next().await {
        if out_tx
            .send(Outbound::Text(event_frame(
                &event, id_field, &id_value, event_type,
            )))
            .await
            .is_err()
        {
            return;
        }
    }
    let _ = out_tx.send(Outbound::SubEnded(key)).await;
}

/// One event frame with an opaque reconnect cursor (event timestamp).
fn event_frame(
    event: &wf_types::events::BaseEvent,
    id_field: &str,
    id_value: &str,
    event_type: &str,
) -> String {
    let mut payload = serde_json::Map::with_capacity(6);
    payload.insert("type".to_string(), Value::String(event_type.to_string()));
    payload.insert(id_field.to_string(), Value::String(id_value.to_string()));
    payload.insert(
        "eventType".to_string(),
        Value::String(event.r#type.as_str().to_string()),
    );
    payload.insert(
        "data".to_string(),
        event
            .metadata
            .clone()
            .map(|m| Value::Object(m.into_iter().collect()))
            .unwrap_or_else(|| json!({})),
    );
    payload.insert(
        "timestamp".to_string(),
        Value::Number(event.timestamp.into()),
    );
    payload.insert(
        "cursor".to_string(),
        Value::String(encode_since(event.timestamp)),
    );
    Value::Object(payload).to_string()
}

/// Replay retained events newer than `since` (at most a bounded window) so a
/// reconnecting client does not lose in-window events. Pure push for live
/// events; the replay window is best-effort over persisted + bus history.
async fn replay_since(
    ctx: &Arc<ApiContext>,
    options: &EventSubscriptionOptions,
    id_field: &'static str,
    id_value: &str,
    event_type: &'static str,
    since: Option<i64>,
    out_tx: &mpsc::Sender<Outbound>,
) {
    let Some(after) = since else {
        return;
    };
    let query = wf_api::EventQueryOptions {
        execution_id: options.execution_id.clone(),
        agent_loop_id: options.agent_loop_id.clone(),
        workflow_id: options.workflow_id.clone(),
        event_types: options.event_types.clone(),
        limit: Some(500),
    };
    let Ok(mut events) = wf_api::infra::events::history(ctx, &query).await else {
        return;
    };
    events.sort_by_key(|e| e.timestamp);
    for (sent, event) in events
        .into_iter()
        .filter(|e| e.timestamp > after)
        .enumerate()
    {
        if sent >= 200 {
            break;
        }
        if out_tx
            .send(Outbound::Text(event_frame(
                &event, id_field, id_value, event_type,
            )))
            .await
            .is_err()
        {
            return;
        }
    }
}

/// Build the `data` object echoing the subscribed dimension id. `json!`
/// cannot use variable keys, hence the explicit map.
fn id_payload(id_field: &str, id_value: &str) -> Value {
    let mut map = serde_json::Map::with_capacity(1);
    map.insert(id_field.to_string(), Value::String(id_value.to_string()));
    Value::Object(map)
}

async fn send_text(tx: &mpsc::Sender<Outbound>, payload: &Value) {
    let _ = tx.send(Outbound::Text(payload.to_string())).await;
}

async fn send_error(tx: &mpsc::Sender<Outbound>, message: impl Into<String>) {
    send_text(
        tx,
        &json!({
            "type": "error",
            "data": { "message": message.into() },
            "timestamp": timestamp_to_iso(now())
        }),
    )
    .await;
}

/// Socket authentication: password session (Basic or cookie) first, then the
/// Realtime connection credential: single-use ticket first, API key second.
/// No-op when auth is disabled. The ticket is minted over an authenticated
/// REST call and bound to the directory scope, so the long-lived key never
/// enters the websocket URL. Query key remains only as an explicit fallback
/// when the ticket service is unavailable. A present `Origin` must match the
/// request host or be explicitly trusted.
fn authenticate_connection(
    auth: &AuthConfig,
    cors: &CorsConfig,
    request: &Request<Body>,
) -> Result<(), String> {
    if !auth.enabled {
        return Ok(());
    }
    if !crate::middleware::socket_origin_allowed(request, cors) {
        return Err("Invalid request origin.".to_string());
    }
    if crate::middleware::password_authorized(auth, request.headers()) {
        return Ok(());
    }
    if let Some(ticket) = crate::middleware::query_param(request.uri(), crate::api::ticket::TICKET_QUERY) {
        if crate::api::ticket::consume(&ticket, &crate::api::ticket::TicketScope::Events) {
            return Ok(());
        }
        return Err("Invalid realtime ticket.".to_string());
    }
    let key = request
        .headers()
        .get(&auth.header_name)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned)
        .or_else(|| {
            if auth.allow_query_param {
                crate::middleware::query_param(request.uri(), &auth.query_param_name)
            } else {
                None
            }
        });
    match key {
        None => Err(format!(
            "Authentication required. Provide API key via {} header or ?{}=<key> query parameter.",
            auth.header_name, auth.query_param_name
        )),
        Some(key) if !auth.api_keys.iter().any(|k| k == &key) => {
            Err("Invalid API key.".to_string())
        }
        Some(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use tokio_tungstenite::tungstenite::protocol::Message as WsMessage;
    use tokio_tungstenite::tungstenite::Error as WsError;
    use wf_metrics::MetricsRegistry;
    use wf_storage::context::StorageContext;

    use super::*;
    use crate::router::serve_full_with_middleware;

    fn make_ctx() -> Arc<ApiContext> {
        Arc::new(ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(wf_resource::registry::ResourceRegistries::new()),
        ))
    }

    type WsStream = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    async fn connect(addr: std::net::SocketAddr, query: &str) -> Result<WsStream, Box<WsError>> {
        let url = format!("ws://{addr}/api/v1/ws{query}");
        let (socket, _) = tokio_tungstenite::connect_async(&url)
            .await
            .map_err(Box::new)?;
        Ok(socket)
    }

    async fn read_text(socket: &mut WsStream) -> String {
        loop {
            match socket.next().await {
                Some(Ok(WsMessage::Text(text))) => return text.to_string(),
                Some(Ok(WsMessage::Ping(_))) | Some(Ok(WsMessage::Pong(_))) => continue,
                Some(Err(err)) => panic!("ws read error: {err}"),
                None => panic!("ws closed unexpectedly"),
                Some(Ok(_)) => panic!("unexpected ws frame"),
            }
        }
    }

    async fn start_server(ctx: Arc<ApiContext>) -> crate::server::ServerHandle {
        let registry = Arc::new(MetricsRegistry::new());
        serve_full_with_middleware(
            registry,
            ctx,
            "127.0.0.1:0".parse().unwrap(),
            Arc::new(crate::middleware::ServerMiddlewareConfig::default()),
            Arc::new(crate::directory::DirectoryContext::new(
                crate::directory::DirectoryConfig::default(),
            )),
        )
        .await
        .expect("server should bind")
    }

    fn make_event(
        execution_id: &str,
        event_type: wf_types::events::EventType,
    ) -> wf_types::events::BaseEvent {
        wf_types::events::BaseEvent {
            id: wf_api::generate_id(),
            r#type: event_type,
            timestamp: now(),
            workflow_id: None,
            execution_id: Some(execution_id.to_string()),
            agent_loop_id: None,

            event_name: None,
            metadata: Some([("nodeId".to_string(), json!("n1"))].into_iter().collect()),
        }
    }

    #[tokio::test]
    async fn ws_full_cycle() {
        let _lock = crate::PROCESS_STATE_TEST_LOCK.lock().await;
        let ctx = make_ctx();
        let handle = start_server(ctx.clone()).await;

        let mut socket = connect(handle.addr(), "").await.expect("ws connect");
        let welcome = read_text(&mut socket).await;
        let welcome: Value = serde_json::from_str(&welcome).unwrap();
        assert_eq!(welcome["type"], "connection");
        assert_eq!(welcome["data"]["message"], "Connected to WF Agent Server");
        let _client_id = welcome["data"]["clientId"].as_str().unwrap().to_string();

        socket
            .send(WsMessage::Text(
                r#"{"type":"subscribe","executionId":"exec-ws-1"}"#.into(),
            ))
            .await
            .unwrap();
        let subscribed = read_text(&mut socket).await;
        let subscribed: Value = serde_json::from_str(&subscribed).unwrap();
        assert_eq!(subscribed["type"], "subscribed");
        assert_eq!(subscribed["data"]["executionId"], "exec-ws-1");

        wf_api::infra::events::dispatch(
            &ctx,
            make_event("exec-ws-1", wf_types::events::EventType::NodeStarted),
        )
        .await
        .unwrap();
        let event_msg = read_text(&mut socket).await;
        let event_msg: Value = serde_json::from_str(&event_msg).unwrap();
        assert_eq!(event_msg["type"], "execution_event");
        assert_eq!(event_msg["executionId"], "exec-ws-1");
        assert_eq!(event_msg["eventType"], "NODE_STARTED");
        assert_eq!(event_msg["data"]["nodeId"], "n1");

        socket
            .send(WsMessage::Text(r#"{"type":"ping"}"#.into()))
            .await
            .unwrap();
        let pong = read_text(&mut socket).await;
        let pong: Value = serde_json::from_str(&pong).unwrap();
        assert_eq!(pong["type"], "pong");

        socket
            .send(WsMessage::Text(
                r#"{"type":"unsubscribe","executionId":"exec-ws-1"}"#.into(),
            ))
            .await
            .unwrap();
        let unsubscribed = read_text(&mut socket).await;
        let unsubscribed: Value = serde_json::from_str(&unsubscribed).unwrap();
        assert_eq!(unsubscribed["type"], "unsubscribed");

        socket.close(None).await.unwrap();
        handle.shutdown().await;
        crate::api::system::server::reset_server_stopping_for_test();
    }

    #[tokio::test]
    async fn ws_terminal_event_ends_subscription() {
        let _lock = crate::PROCESS_STATE_TEST_LOCK.lock().await;
        let ctx = make_ctx();
        let handle = start_server(ctx.clone()).await;

        let mut socket = connect(handle.addr(), "").await.expect("ws connect");
        let _welcome = read_text(&mut socket).await;

        socket
            .send(WsMessage::Text(
                r#"{"type":"subscribe","executionId":"exec-terminal"}"#.into(),
            ))
            .await
            .unwrap();
        let _subscribed = read_text(&mut socket).await;

        wf_api::infra::events::dispatch(
            &ctx,
            make_event(
                "exec-terminal",
                wf_types::events::EventType::WorkflowExecutionCompleted,
            ),
        )
        .await
        .unwrap();
        let event_msg = read_text(&mut socket).await;
        let event_msg: Value = serde_json::from_str(&event_msg).unwrap();
        assert_eq!(event_msg["eventType"], "WORKFLOW_EXECUTION_COMPLETED");

        socket
            .send(WsMessage::Text(r#"{"type":"ping"}"#.into()))
            .await
            .unwrap();
        let pong = read_text(&mut socket).await;
        let pong: Value = serde_json::from_str(&pong).unwrap();
        assert_eq!(pong["type"], "pong");

        socket.close(None).await.unwrap();
        handle.shutdown().await;
        crate::api::system::server::reset_server_stopping_for_test();
    }

    #[tokio::test]
    async fn ws_agent_loop_subscription() {
        let _lock = crate::PROCESS_STATE_TEST_LOCK.lock().await;
        let ctx = make_ctx();
        let handle = start_server(ctx.clone()).await;

        let mut socket = connect(handle.addr(), "").await.expect("ws connect");
        let _welcome = read_text(&mut socket).await;

        socket
            .send(WsMessage::Text(
                r#"{"type":"subscribe","agentLoopId":"loop-ws-1"}"#.into(),
            ))
            .await
            .unwrap();
        let subscribed = read_text(&mut socket).await;
        let subscribed: Value = serde_json::from_str(&subscribed).unwrap();
        assert_eq!(subscribed["type"], "subscribed");
        assert_eq!(subscribed["data"]["agentLoopId"], "loop-ws-1");

        let mut event = make_event("exec-ws-loop", wf_types::events::EventType::NodeStarted);
        event.agent_loop_id = Some("loop-ws-1".to_string());
        wf_api::infra::events::dispatch(&ctx, event).await.unwrap();
        let event_msg = read_text(&mut socket).await;
        let event_msg: Value = serde_json::from_str(&event_msg).unwrap();
        assert_eq!(event_msg["type"], "agent_loop_event");
        assert_eq!(event_msg["agentLoopId"], "loop-ws-1");
        assert_eq!(event_msg["eventType"], "NODE_STARTED");

        socket
            .send(WsMessage::Text(
                r#"{"type":"unsubscribe","agentLoopId":"loop-ws-1"}"#.into(),
            ))
            .await
            .unwrap();
        let unsubscribed = read_text(&mut socket).await;
        let unsubscribed: Value = serde_json::from_str(&unsubscribed).unwrap();
        assert_eq!(unsubscribed["type"], "unsubscribed");

        socket.close(None).await.unwrap();
        handle.shutdown().await;
        crate::api::system::server::reset_server_stopping_for_test();
    }

    #[tokio::test]
    async fn ws_rejects_invalid_messages() {
        let _lock = crate::PROCESS_STATE_TEST_LOCK.lock().await;
        let ctx = make_ctx();
        let handle = start_server(ctx.clone()).await;

        let mut socket = connect(handle.addr(), "").await.expect("ws connect");
        let _welcome = read_text(&mut socket).await;

        socket
            .send(WsMessage::Text("not json".into()))
            .await
            .unwrap();
        let error_msg = read_text(&mut socket).await;
        let error_msg: Value = serde_json::from_str(&error_msg).unwrap();
        assert_eq!(error_msg["type"], "error");
        assert_eq!(error_msg["data"]["message"], "Invalid message format");

        socket
            .send(WsMessage::Text(r#"{"type":"bogus"}"#.into()))
            .await
            .unwrap();
        let error_msg = read_text(&mut socket).await;
        let error_msg: Value = serde_json::from_str(&error_msg).unwrap();
        assert_eq!(error_msg["type"], "error");
        assert_eq!(error_msg["data"]["message"], "Unknown message type: bogus");

        socket.close(None).await.unwrap();
        handle.shutdown().await;
        crate::api::system::server::reset_server_stopping_for_test();
    }

    #[tokio::test]
    async fn ws_auth_accepts_valid_key_and_rejects_missing() {
        let _lock = crate::PROCESS_STATE_TEST_LOCK.lock().await;
        let ctx = make_ctx();
        let config = crate::middleware::ServerMiddlewareConfig {
            auth: crate::middleware::AuthConfig {
                enabled: true,
                api_keys: vec!["secret".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        let registry = Arc::new(MetricsRegistry::new());
        let handle = serve_full_with_middleware(
            registry,
            ctx,
            "127.0.0.1:0".parse().unwrap(),
            Arc::new(config),
            Arc::new(crate::directory::DirectoryContext::new(
                crate::directory::DirectoryConfig::default(),
            )),
        )
        .await
        .expect("server should bind");

        let mut socket = connect(handle.addr(), "?api_key=secret")
            .await
            .expect("ws connect with key");
        let _welcome = read_text(&mut socket).await;
        socket.close(None).await.unwrap();

        // Without a key the path is guarded twice: the HTTP middleware
        // rejects the upgrade (handshake fails) or the WS handler closes
        // with 4001. Either outcome proves the guard.
        if let Ok(mut socket) = connect(handle.addr(), "").await {
            match socket.next().await {
                Some(Ok(WsMessage::Close(Some(frame)))) => {
                    assert_eq!(
                        frame.code,
                        tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Library(
                            4001
                        ),
                        "rejection must use close code 4001"
                    );
                }
                other => panic!("expected close frame with code 4001, got {other:?}"),
            }
        }
        handle.shutdown().await;
        crate::api::system::server::reset_server_stopping_for_test();
    }
}

#[cfg(test)]
mod protocol_tests {
    use super::*;
    use wf_types::events::{BaseEvent, EventType};
    use wf_types::Id;

    #[test]
    fn subscription_target_prefers_explicit_dimensions() {
        let target = subscription_target(&serde_json::json!({
            "type": "subscribe",
            "executionId": "exec-1",
            "agentLoopId": "loop-1"
        }))
        .expect("execution target");
        assert_eq!(target.key, "exec:exec-1");
        assert_eq!(target.id_field, "executionId");
        assert_eq!(target.event_type, "execution_event");
        assert_eq!(target.options.execution_id.as_deref(), Some("exec-1"));

        let target = subscription_target(&serde_json::json!({
            "workflowId": "wf-1"
        }))
        .expect("workflow target");
        assert_eq!(target.key, "flow:wf-1");
        assert_eq!(target.options.workflow_id.as_deref(), Some("wf-1"));
    }

    #[test]
    fn subscription_target_supports_notifications_and_checkpoint_filters() {
        let notifications = subscription_target(&serde_json::json!({
            "notifications": true
        }))
        .expect("notification target");
        assert_eq!(notifications.key, "notifications");
        let types = notifications
            .options
            .event_types
            .expect("notification types");
        assert!(types.contains(&EventType::ToolApprovalRequested));
        assert!(types.contains(&EventType::Error));

        let checkpoint = subscription_target(&serde_json::json!({
            "checkpoint": true,
            "filePath": "src/lib.rs",
            "snapshotId": "commit-1"
        }))
        .expect("checkpoint target");
        assert_eq!(checkpoint.key, "checkpoint:src/lib.rs:commit-1");
        assert!(checkpoint.options.checkpoint_only);
        assert_eq!(checkpoint.options.file_path.as_deref(), Some("src/lib.rs"));
        assert_eq!(checkpoint.options.snapshot_id.as_deref(), Some("commit-1"));
    }

    #[test]
    fn unsupported_subscription_has_no_target() {
        assert!(subscription_target(&serde_json::json!({"type": "subscribe"})).is_none());
        assert!(
            subscription_target(&serde_json::json!({"executionId": ""})).is_none(),
            "empty identifiers must not subscribe to everything"
        );
    }

    #[test]
    fn reconnect_cursor_round_trips_and_rejects_garbage() {
        let token = encode_since(1_234);
        assert_eq!(decode_since(&token), Some(1_234));
        assert_eq!(decode_sse_since(&token), Some(1_234));
        assert_eq!(decode_sse_since("999"), Some(999));
        assert_eq!(decode_since("not-hex"), None);
    }

    #[test]
    fn event_frame_carries_identity_event_type_and_cursor() {
        let event = BaseEvent {
            id: Id::from("event-1".to_string()),
            r#type: EventType::CheckpointCreated,
            timestamp: 77,
            event_name: None,
            workflow_id: None,
            execution_id: Some(Id::from("exec-1".to_string())),
            agent_loop_id: None,
            metadata: Some(HashMap::from([(
                "path".to_string(),
                Value::String("a.txt".to_string()),
            )])),
        };
        let frame = event_frame(&event, "executionId", "exec-1", "execution_event");
        let payload: Value = serde_json::from_str(&frame).expect("frame json");
        assert_eq!(payload["type"], "execution_event");
        assert_eq!(payload["executionId"], "exec-1");
        assert_eq!(payload["eventType"], "CHECKPOINT_CREATED");
        assert_eq!(payload["data"]["path"], "a.txt");
        assert_eq!(payload["timestamp"], 77);
        assert_eq!(
            decode_since(payload["cursor"].as_str().expect("cursor")),
            Some(77)
        );
    }
}
