//! One language-server connection: framed stdio transport, JSON-RPC
//! correlation, server-to-client request routing and the initialize
//! handshake.
//!
//! Concurrency contract mirrors `wf-acp`: the read loop never awaits a
//! request it issued itself (server-to-client requests are answered from
//! spawned tasks), requests may be in flight concurrently (there is no
//! single-turn lock), and locks are never held across an await point
//! that could re-enter the writer.

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dashmap::DashMap;
use serde_json::{json, Value};
use tokio::io::BufReader;
use tokio::process::ChildStdin;
use tokio::sync::{broadcast, oneshot, Mutex as TokioMutex, RwLock as TokioRwLock};

use crate::error::{LspError, LspResult};
use crate::framing;
use crate::jsonrpc::{self, Message, RequestId};
use crate::process::{spawn_server_process, terminate_spawned, SandboxHook, SpawnedServerProcess};

/// Answers one server-to-client request. The application layer registers
/// the handler that forwards to the attached frontend client.
pub type ServerRequestHandler = Arc<
    dyn Fn(String, Value) -> Pin<Box<dyn Future<Output = LspResult<Value>> + Send>> + Send + Sync,
>;

/// Notification broadcast capacity. Diagnostics bursts must not stall
/// the read loop; a lagging subscriber loses the oldest entries and is
/// told via the broadcast lag signal to resync from the snapshot.
const NOTIFICATION_CAPACITY: usize = 256;

/// Default bound for one request round trip before `$/cancelRequest`.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Hard cap on concurrently in-flight requests. Editors legitimately
/// overlap hover/completion/definition calls, but an unbounded pending
/// map lets a wedged server accumulate waiters forever.
pub const MAX_PENDING_REQUESTS: usize = 256;

/// Bound on one framed write. A server that stops reading its stdin
/// must not stall every caller behind the writer mutex forever; a
/// timed-out write leaves the stream unusable, which the caller
/// surfaces as a timeout and session supervision then owns.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

type PendingMap = DashMap<String, oneshot::Sender<LspResult<Value>>>;

pub struct LspConnection {
    writer: TokioMutex<ChildStdin>,
    pending: Arc<PendingMap>,
    next_id: AtomicI64,
    notifications: broadcast::Sender<Value>,
    server_handler: TokioRwLock<Option<ServerRequestHandler>>,
    capabilities: std::sync::Mutex<Option<Value>>,
    position_encoding: std::sync::Mutex<String>,
    exited: AtomicBool,
    process: SpawnedServerProcess,
    reader_task: TokioMutex<Option<tokio::task::JoinHandle<()>>>,
}

impl LspConnection {
    /// Spawn a language server and start its reader task. The server is
    /// not initialized yet; call [`Self::initialize`] with the client's
    /// parameters before sending document traffic.
    pub async fn start(
        command: &str,
        args: &[String],
        env: &HashMap<String, String>,
        cwd: &Path,
        sandbox_hook: Option<SandboxHook>,
    ) -> LspResult<Arc<Self>> {
        let mut spawned =
            spawn_server_process(command, args, env, Some(cwd), sandbox_hook.as_ref()).await?;
        let stdin = spawned
            .stdin
            .take()
            .ok_or_else(|| LspError::process("language server stdin unavailable"))?;
        let stdout = spawned
            .stdout
            .take()
            .ok_or_else(|| LspError::process("language server stdout unavailable"))?;
        let (notifications, _) = broadcast::channel(NOTIFICATION_CAPACITY);
        let connection = Arc::new(Self {
            writer: TokioMutex::new(stdin),
            pending: Arc::new(DashMap::new()),
            next_id: AtomicI64::new(1),
            notifications,
            server_handler: TokioRwLock::new(None),
            capabilities: std::sync::Mutex::new(None),
            position_encoding: std::sync::Mutex::new("utf-16".to_string()),
            exited: AtomicBool::new(false),
            process: spawned,
            reader_task: TokioMutex::new(None),
        });
        let weak = Arc::downgrade(&connection);
        let task = tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            loop {
                let message = match framing::read_message(&mut reader).await {
                    Ok(Some(value)) => value,
                    Ok(None) => break,
                    Err(err) => {
                        tracing::warn!(error = %err, "language server stream ended with error");
                        break;
                    }
                };
                let Some(connection) = weak.upgrade() else {
                    break;
                };
                match jsonrpc::parse_message(&message) {
                    Ok(Message::Response { id, outcome }) => {
                        connection.complete_pending(&id, outcome);
                    }
                    Ok(Message::Notification { .. }) => {
                        let _ = connection.notifications.send(message);
                    }
                    Ok(Message::Request { id, method, params }) => {
                        connection.spawn_server_request(id, method, params);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "dropping malformed LSP message");
                    }
                }
            }
            if let Some(connection) = weak.upgrade() {
                connection.mark_exited();
            }
        });
        *connection.reader_task.lock().await = Some(task);
        Ok(connection)
    }

    fn complete_pending(&self, id: &RequestId, outcome: Result<Value, jsonrpc::RpcErrorBody>) {
        if let Some((_, sender)) = self.pending.remove(&id.key()) {
            let mapped = match outcome {
                Ok(value) => Ok(value),
                Err(body) => Err(LspError::rpc(body.code, body.message, body.data)),
            };
            let _ = sender.send(mapped);
        }
    }

    fn spawn_server_request(self: &Arc<Self>, id: RequestId, method: String, params: Value) {
        let handler = {
            // Clone the handler Arc out of the lock before spawning; the
            // lock must never be held across the handler's awaits.
            match self.server_handler.try_read() {
                Ok(guard) => guard.clone(),
                Err(_) => None,
            }
        };
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let response = match handler {
                Some(handler) => match handler(method.clone(), params).await {
                    Ok(result) => jsonrpc::response_value(&id, &result),
                    Err(err) => jsonrpc::error_response_value(
                        &id,
                        &jsonrpc::RpcErrorBody {
                            code: -32603,
                            message: err.to_string(),
                            data: None,
                        },
                    ),
                },
                None => jsonrpc::error_response_value(&id, &jsonrpc::method_not_found(&method)),
            };
            if let Err(err) = this.write_value(&response).await {
                tracing::debug!(error = %err, "failed answering server-to-client request");
            }
        });
    }

    fn mark_exited(&self) {
        self.exited.store(true, Ordering::SeqCst);
        let keys: Vec<String> = self.pending.iter().map(|e| e.key().clone()).collect();
        for key in keys {
            if let Some((_, sender)) = self.pending.remove(&key) {
                let _ = sender.send(Err(LspError::connection(
                    "language server exited with requests still in flight",
                )));
            }
        }
        let _ = self.notifications.send(json!({
            "jsonrpc": "2.0",
            "method": "wf-lsp/serverExited",
            "params": {"reason": "language server exited"}
        }));
    }

    async fn write_value(&self, value: &Value) -> LspResult<()> {
        let mut guard = self.writer.lock().await;
        match tokio::time::timeout(WRITE_TIMEOUT, framing::write_message(&mut *guard, value)).await
        {
            Ok(result) => result,
            Err(_) => Err(LspError::Timeout(format!(
                "language server did not accept a message within {WRITE_TIMEOUT:?}"
            ))),
        }
    }

    /// Cancel one in-flight request: drops its pending entry (the
    /// waiter observes [`LspError::Cancelled`]) and tells the server
    /// to abandon the work via `$/cancelRequest` when it was sent.
    pub async fn cancel_request(&self, id: &RequestId) -> LspResult<()> {
        if let Some((_, sender)) = self.pending.remove(&id.key()) {
            let _ = sender.send(Err(LspError::Cancelled(format!(
                "request {} cancelled by the client",
                id.key()
            ))));
        }
        let cancel = serde_json::json!({"id": id.to_value()});
        self.notify_raw("$/cancelRequest", &cancel).await
    }

    /// Send one request and await its correlated response. On timeout
    /// the pending entry is dropped and a `$/cancelRequest` notification
    /// is issued so the server can abandon the work.
    pub async fn request(
        &self,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> LspResult<Value> {
        if self.exited.load(Ordering::SeqCst) {
            return Err(LspError::connection(format!(
                "language server already exited; cannot send {method}"
            )));
        }
        if self.pending.len() >= MAX_PENDING_REQUESTS {
            return Err(LspError::CapabilityUnavailable(format!(
                "too many in-flight language server requests (cap {MAX_PENDING_REQUESTS}); \
                 cannot send {method}"
            )));
        }
        let raw_id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let id = RequestId::Number(raw_id);
        let (sender, receiver) = oneshot::channel();
        self.pending.insert(id.key(), sender);
        let message = jsonrpc::request_value(&id, method, params);
        if let Err(err) = self.write_value(&message).await {
            self.pending.remove(&id.key());
            return Err(err);
        }
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => {
                self.pending.remove(&id.key());
                Err(LspError::connection(format!(
                    "language server connection closed before replying to {method}"
                )))
            }
            Err(_) => {
                self.pending.remove(&id.key());
                let cancel = json!({"id": raw_id});
                if let Err(err) = self.notify_raw("$/cancelRequest", &cancel).await {
                    tracing::debug!(error = %err, "failed sending cancel request");
                }
                Err(LspError::Timeout(format!(
                    "{method} did not answer within {timeout:?}"
                )))
            }
        }
    }

    async fn notify_raw(&self, method: &str, params: &Value) -> LspResult<()> {
        if self.exited.load(Ordering::SeqCst) {
            return Err(LspError::connection(format!(
                "language server already exited; cannot send {method}"
            )));
        }
        self.write_value(&jsonrpc::notification_value(method, params))
            .await
    }

    /// Send one notification. Notifications issued after the server
    /// exited are errors so callers notice the stale session instead of
    /// silently losing document sync.
    pub async fn notify(&self, method: &str, params: &Value) -> LspResult<()> {
        self.notify_raw(method, params).await
    }

    /// Run the `initialize` handshake: forward the client's parameters,
    /// snapshot the server capabilities and negotiated position
    /// encoding, then send `initialized`. Returns the raw initialize
    /// result for the caller to relay.
    pub async fn initialize(&self, params: &Value, timeout: Duration) -> LspResult<Value> {
        let result = self.request("initialize", params, timeout).await?;
        let capabilities = result.get("capabilities").cloned().unwrap_or(Value::Null);
        let encoding = capabilities
            .get("positionEncoding")
            .and_then(Value::as_str)
            .unwrap_or("utf-16")
            .to_string();
        {
            let mut guard = match self.capabilities.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            *guard = Some(capabilities);
        }
        {
            let mut guard = match self.position_encoding.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            *guard = encoding;
        }
        self.notify("initialized", &json!({})).await?;
        Ok(result)
    }

    /// Register the handler answering server-to-client requests.
    pub async fn set_server_request_handler(&self, handler: ServerRequestHandler) {
        *self.server_handler.write().await = Some(handler);
    }

    /// Subscribe to server notifications (raw JSON-RPC message values).
    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.notifications.subscribe()
    }

    /// Typed negotiation outcome parsed from the initialize result
    /// (sync kind, save text, command allowlist, encoding).
    pub fn server_capabilities(&self) -> crate::capabilities::ServerCapabilities {
        match self.capabilities() {
            Some(raw) => crate::capabilities::ServerCapabilities::from_capabilities(&raw),
            None => crate::capabilities::ServerCapabilities::default(),
        }
    }

    /// Server capabilities snapshot from the initialize result, if any.
    pub fn capabilities(&self) -> Option<Value> {
        match self.capabilities.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Whether the server declared the given top-level capability key
    /// (e.g. `hoverProvider`) with a truthy value.
    pub fn has_capability(&self, key: &str) -> bool {
        let Some(caps) = self.capabilities() else {
            return false;
        };
        match caps.get(key) {
            Some(Value::Bool(v)) => *v,
            Some(Value::Object(_)) => true,
            _ => false,
        }
    }

    /// Negotiated position encoding (`utf-16` unless the server chose
    /// another encoding the client offered).
    pub fn position_encoding(&self) -> String {
        match self.position_encoding.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    pub fn is_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    pub fn pid(&self) -> Option<u32> {
        match self.process.child.try_lock() {
            Ok(guard) => guard.as_ref().and_then(|child| child.id()),
            Err(_) => None,
        }
    }

    /// Bounded stderr tail for failure diagnostics.
    pub fn stderr_tail(&self) -> String {
        match self.process.stderr_tail.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Orderly close: `shutdown` request, `exit` notification, then
    /// process-group termination as the backstop.
    pub async fn shutdown(&self, timeout: Duration) {
        if !self.is_exited() {
            let _ = self.request("shutdown", &Value::Null, timeout).await;
            let _ = self.notify("exit", &Value::Null).await;
        }
        // Give a well-behaved server a moment to exit on `exit` before
        // signalling the group.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        loop {
            if self.is_exited() || tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        terminate_spawned(&self.process).await;
        if let Some(task) = self.reader_task.lock().await.take() {
            task.abort();
        }
        self.mark_exited();
    }
}
