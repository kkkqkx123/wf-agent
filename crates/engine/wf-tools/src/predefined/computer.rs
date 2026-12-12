//! Predefined computer-use tools: a desktop driver internalized as native
//! tools.
//!
//! The driver already speaks MCP, so this module is deliberately thin on the
//! wire side: it reuses the shared connection manager, keeps the driver's own
//! input schema, and contributes only what a desktop action needs beyond a
//! transport - a stable id, a risk level and exposure tier, an approval gate,
//! the per-execution session, serialized input, and the effect/error semantics
//! that turn "sent" into something the model can reason about.
//!
//! Parameter schemas are never reshaped. Driver inputs carry cross-field
//! constraints (a click target is either element-bound or pixel-bound, and the
//! pixel form needs the capture it was observed in) that a second schema could
//! only approximate; the driver validates and rejects, so a copy would drift
//! into rejections the model cannot diagnose.

pub mod catalog;
pub mod effect;
pub mod session;

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use wf_integration::ComputerConfig;
use wf_types::tool::{Tool, ToolExposure, ToolMetadata, ToolType};

use crate::error::{ToolError, ToolResult};
// Screenshots forwarded per call. A batch tool can otherwise return one
// screenshot per step and flood the context.
use crate::executor::StatelessAsyncHandler;
use crate::image_blocks::MAX_IMAGES_PER_CALL;
use crate::mcp::connection::McpConnectionManager;
use crate::mcp::registration::convert_input_schema;
use crate::mcp::rmcp_client::McpToolInfo;
use crate::registry::ToolRegistry;
use crate::tool_failure::ToolFailureCode;

pub use catalog::{exposure_for, policy_for, static_policy, ComputerToolPolicy};
pub use effect::{
    driver_blocks, DriverOutcome, EFFECT_CONFIRMED, EFFECT_PARTIAL, EFFECT_REFUSED,
    EFFECT_SUSPECTED_NOOP, EFFECT_UNVERIFIABLE,
};
pub use session::{session_name, SessionBook, SESSION_PREFIX};

/// Prefix namespacing computer tools away from local and generic MCP ids.
pub const COMPUTER_TOOL_PREFIX: &str = "computer_";
/// Session parameter the adapter injects on every call that accepts one.
pub const SESSION_PARAM: &str = "session";
/// Tool used to revive a named session.
const SESSION_START_TOOL: &str = "start_session";
/// Tool used to check that a named session still exists.
const SESSION_PROBE_TOOL: &str = "get_session";
/// Tool used to release a named session at execution end.
const SESSION_END_TOOL: &str = "end_session";
/// Metadata key marking a tool as always requiring a human.
const MANUAL_GATE_KEY: &str = "requires_manual_gate";

/// Native tool id for one driver tool.
pub fn computer_tool_id(name: &str) -> String {
    format!("{COMPUTER_TOOL_PREFIX}{name}")
}

/// Assembled tool surface for cost visibility. Counts only what the model
/// can actually see: denied and hidden entries are excluded, direct entries
/// cost a full declaration, discoverable entries cost one metadata line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComputerCost {
    pub direct: usize,
    pub discoverable: usize,
    pub excluded: usize,
    pub est_tokens: u64,
}

/// Estimate the assembled surface. Denied tools and hidden tools without an
/// explicit allow are excluded; everything else follows the exposure table.
/// The estimate uses the same character folding the repo already uses
/// elsewhere, so it stays comparable without pretending to be exact.
pub fn estimate_computer_cost(tools: &[McpToolInfo], config: &ComputerConfig) -> ComputerCost {
    let mut direct = 0usize;
    let mut discoverable = 0usize;
    let mut excluded = 0usize;
    let mut chars = 0usize;
    for info in tools {
        if !config.tool_allowed(&info.name) {
            excluded += 1;
            continue;
        }
        let policy = catalog::policy_for(&info.name, info.annotations.as_ref());
        let exposure = catalog::exposure_for(policy, config.tool_explicitly_allowed(&info.name));
        match exposure {
            ToolExposure::Direct | ToolExposure::DirectModelOnly => {
                direct += 1;
                let description = info.description.as_deref().unwrap_or("").len();
                let schema = info
                    .input_schema
                    .as_ref()
                    .and_then(|schema| serde_json::to_string(schema).ok())
                    .map(|text| text.len())
                    .unwrap_or(0);
                chars += description + schema;
            }
            ToolExposure::Discoverable => {
                discoverable += 1;
                chars += info.name.len() + info.description.as_deref().unwrap_or("").len() + 64;
            }
            ToolExposure::Hidden => {
                excluded += 1;
            }
        }
    }
    let est_tokens = ((chars as f64) / 3.5).ceil() as u64;
    ComputerCost {
        direct,
        discoverable,
        excluded,
        est_tokens,
    }
}

/// One call into the driver, described without borrowing the handler state.
pub struct ComputerCall<'a> {
    /// Driver-side tool name.
    pub tool: &'a str,
    /// Model-supplied arguments.
    pub args: Value,
    /// Owning execution; decides the driver session.
    pub execution_id: &'a str,
    /// Whether the tool declares a `session` input.
    pub accepts_session: bool,
    /// Whether the call drives input and must be serialized.
    pub input: bool,
    /// Whether re-issuing the call after a lost session is harmless.
    pub retry_safe: bool,
    /// Abort signal of the owning execution.
    pub cancellation: Option<CancellationToken>,
}

/// Live handle to one desktop backend.
///
/// Cloned into every handler. Holds the connection manager, the session book
/// and the input lock, so all tools of one backend share both the session map
/// and the serialization point.
#[derive(Clone)]
pub struct ComputerDriver {
    manager: Arc<McpConnectionManager>,
    server: String,
    config: ComputerConfig,
    sessions: Arc<SessionBook>,
    input_lock: Arc<tokio::sync::Mutex<()>>,
    /// One async lock per session name. `ensure_session` is idempotent on the
    /// driver, but two concurrent observations of the same execution would
    /// still issue a redundant start/probe pair; serializing per session keeps
    /// one call per state transition without blocking other executions.
    session_locks: Arc<dashmap::DashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Outcome of the most recent best-effort release, for leak debugging.
    last_release: Arc<std::sync::Mutex<Option<String>>>,
}

impl ComputerDriver {
    pub fn new(
        manager: Arc<McpConnectionManager>,
        server: impl Into<String>,
        config: ComputerConfig,
    ) -> Self {
        let sessions = Arc::new(SessionBook::new(Duration::from_millis(
            config.session_idle_renewal_ms,
        )));
        Self {
            manager,
            server: server.into(),
            config,
            sessions,
            input_lock: Arc::new(tokio::sync::Mutex::new(())),
            session_locks: Arc::new(dashmap::DashMap::new()),
            last_release: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Best-effort count of sessions the adapter still treats as live.
    pub fn active_session_count(&self) -> usize {
        self.sessions.active_count()
    }

    /// Outcome of the most recent best-effort release, if any.
    pub fn last_release(&self) -> Option<String> {
        wf_common::lock::lock_ok(self.last_release.lock()).clone()
    }

    /// Best-effort release for one execution. Never fails, never asks for
    /// approval and never takes the input lock: closing must not be stuck
    /// behind a human prompt or a busy desktop. Failures only update the
    /// recorded outcome; the idle TTL remains the fallback.
    pub async fn release_execution(&self, execution_id: &str) {
        crate::approval::clear_computer_grants_for_execution(execution_id);
        let session = session::session_name(execution_id);
        if !self.sessions.is_active(&session) {
            *wf_common::lock::lock_ok(self.last_release.lock()) =
                Some(format!("inactive:{session}"));
            return;
        }
        let outcome = self
            .manager
            .call_tool_on_server(
                &self.server,
                SESSION_END_TOOL,
                &json!({ SESSION_PARAM: session }),
                self.config.call_timeout_ms,
            )
            .await;
        let note = match outcome {
            Ok(value) => {
                let parsed = DriverOutcome::read(&value);
                if parsed.is_failure() {
                    format!(
                        "driver refused:{session}:{}",
                        parsed.error_code.as_deref().unwrap_or("refused")
                    )
                } else {
                    format!("ok:{session}")
                }
            }
            Err(error) => format!("transport:{session}:{error}"),
        };
        if note.starts_with("transport:") {
            tracing::warn!(session = %session, note = %note, "computer session release failed");
        } else {
            tracing::debug!(session = %session, note = %note, "computer session released");
        }
        self.sessions.mark_lost(&session);
        self.sessions.forget_idle(Duration::from_millis(
            wf_integration::DRIVER_SESSION_IDLE_TTL_MS,
        ));
        *wf_common::lock::lock_ok(self.last_release.lock()) = Some(note);
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    pub fn config(&self) -> &ComputerConfig {
        &self.config
    }

    /// Re-discover the catalogue from the live backend.
    pub async fn discover(&self) -> ToolResult<Vec<McpToolInfo>> {
        self.manager.discover_tools(&self.server).await
    }

    /// Run one driver tool and shape the result for the model.
    pub async fn call(&self, request: ComputerCall<'_>) -> ToolResult<Value> {
        let ComputerCall {
            tool,
            mut args,
            execution_id,
            accepts_session,
            input,
            retry_safe,
            cancellation,
        } = request;

        let session = session::session_name(execution_id);
        if accepts_session {
            self.ensure_session(&session, cancellation.as_ref()).await?;
            let object = match args {
                Value::Object(object) => object,
                Value::Null => serde_json::Map::new(),
                other => {
                    return Err(ToolError::ValidationFailed(format!(
                        "computer tool '{tool}' expects a JSON object, got {other}"
                    )))
                }
            };
            args = Value::Object(object);
            if let Some(object) = args.as_object_mut() {
                // The adapter owns the session: a model-supplied value would
                // silently move the call onto someone else's cursor.
                object.insert(SESSION_PARAM.to_string(), Value::String(session.clone()));
            }
        }

        let mut result = {
            let _guard = if input {
                Some(self.input_lock.lock().await)
            } else {
                None
            };
            self.invoke(tool, &args, cancellation.clone()).await?
        };
        let mut outcome = DriverOutcome::read(&result);

        if outcome.is_failure()
            && retry_safe
            && accepts_session
            && effect::is_session_lost(outcome.error_code.as_deref())
        {
            self.sessions.mark_lost(&session);
            self.ensure_session(&session, cancellation.as_ref()).await?;
            result = self.invoke(tool, &args, cancellation).await?;
            outcome = DriverOutcome::read(&result);
        }

        let mut blocks = effect::driver_blocks(
            &result,
            self.config.text_only == wf_integration::ComputerTextMode::Always,
            MAX_IMAGES_PER_CALL,
        );
        if let Some(marker) = outcome.marker() {
            blocks.insert(0, json!({ "type": "text", "text": marker }));
        }
        let driver_facts = result.get("structuredContent").cloned();
        if outcome.is_failure() {
            let message = failure_message(tool, &result, &outcome);
            let code = failure_code_for_outcome(&outcome);
            return Ok(effect::call_payload(
                blocks,
                &outcome,
                driver_facts,
                Some((code, message)),
            ));
        }
        Ok(effect::call_payload(blocks, &outcome, driver_facts, None))
    }

    /// Call one driver tool, racing the call against the execution's abort
    /// signal so a stop lands instead of waiting out the desktop.
    async fn invoke(
        &self,
        tool: &str,
        args: &Value,
        cancellation: Option<CancellationToken>,
    ) -> ToolResult<Value> {
        let call =
            self.manager
                .call_tool_on_server(&self.server, tool, args, self.config.call_timeout_ms);
        match cancellation {
            Some(token) => {
                if token.is_cancelled() {
                    return Err(ToolError::Cancelled {
                        tool_id: computer_tool_id(tool),
                    });
                }
                tokio::select! {
                    biased;
                    _ = token.cancelled() => Err(ToolError::Cancelled {
                        tool_id: computer_tool_id(tool),
                    }),
                    result = call => result,
                }
            }
            None => call.await,
        }
    }

    /// Make sure the execution's session exists and is recent enough to use.
    async fn ensure_session(
        &self,
        session: &str,
        cancellation: Option<&CancellationToken>,
    ) -> ToolResult<()> {
        // Hold this session's lock across the whole transition: two callers
        // for the same execution must not both decide "not active" and issue
        // a redundant start. Clone the Arc so no DashMap guard lives across
        // an await point.
        let lock = self
            .session_locks
            .entry(session.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        let _guard = lock.lock().await;
        let token = cancellation.cloned();
        if self.sessions.is_active(session) {
            if !self.sessions.needs_probe(session) {
                return Ok(());
            }
            let probe = self
                .invoke(
                    SESSION_PROBE_TOOL,
                    &json!({ SESSION_PARAM: session }),
                    token.clone(),
                )
                .await;
            match probe {
                Ok(value) if !DriverOutcome::read(&value).is_failure() => {
                    self.sessions.mark_active(session);
                    return Ok(());
                }
                Ok(_) => self.sessions.mark_lost(session),
                Err(error) => {
                    // A transport failure says nothing about the session;
                    // surface it instead of silently recreating state.
                    return Err(error);
                }
            }
        }
        let started = self
            .invoke(
                SESSION_START_TOOL,
                &json!({ SESSION_PARAM: session }),
                token,
            )
            .await?;
        let outcome = DriverOutcome::read(&started);
        if outcome.is_failure() {
            let message = failure_message(SESSION_START_TOOL, &started, &outcome);
            return Err(ToolError::ExecutionFailed {
                tool_id: computer_tool_id(SESSION_START_TOOL),
                reason: message,
            });
        }
        self.sessions.mark_active(session);
        // Lazy cleanup on purpose: sessions are created far less often than
        // they are used, and a periodic sweeper would add a timer and a task
        // for the same bound. Every new session is a natural checkpoint, and
        // a long-lived process with no new sessions has no entries to grow.
        self.sessions.forget_idle(Duration::from_millis(
            wf_integration::DRIVER_SESSION_IDLE_TTL_MS,
        ));
        Ok(())
    }
}

/// Failure class for one driver outcome.
///
/// A partial action is not a plain failure: part of it took effect, so the
/// model may repair it in place and the circuit breaker must not count it
/// against the tool. `partial` usually carries no error code, so reading only
/// the code never reached this class. The driver's own effect claim wins.
fn failure_code_for_outcome(outcome: &DriverOutcome) -> ToolFailureCode {
    if outcome.effect == effect::ActionEffect::Partial {
        ToolFailureCode::PartialFailure
    } else {
        effect::failure_code_for_driver_code(outcome.error_code.as_deref())
    }
}

/// Model-facing message for a failed call: the driver's own text when it has
/// one, because it names the recovery ("call get_window_state again").
fn failure_message(tool: &str, result: &Value, outcome: &DriverOutcome) -> String {
    let text = result
        .get("content")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|item| item.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let text = text.trim();
    if !text.is_empty() {
        return text.to_string();
    }
    if let Some(summary) = outcome.summary.as_deref() {
        return summary.to_string();
    }
    match outcome.error_code.as_deref() {
        Some(code) => format!("{tool} failed ({code})"),
        None => format!("{tool} reported failure"),
    }
}

/// Build the native tool definition for one discovered driver tool.
///
/// The config is read-only intent from the integration layer: reveal/deny
/// lists, grant scope and observation policy are declared there and only
/// interpreted here. This function never mutates integration state.
fn computer_tool(info: &McpToolInfo, config: &ComputerConfig) -> (Tool, ComputerToolPolicy) {
    let policy = catalog::policy_for(&info.name, info.annotations.as_ref());
    let exposure = catalog::exposure_for(policy, config.tool_explicitly_allowed(&info.name));
    let mut parameters = info
        .input_schema
        .as_ref()
        .map(convert_input_schema)
        .unwrap_or_else(|| convert_input_schema(&json!({ "type": "object" })));
    // The adapter supplies the session, so it is not part of the model's
    // contract: leaving it visible invites values that would be overwritten.
    parameters.properties.remove(SESSION_PARAM);
    parameters.required.retain(|name| name != SESSION_PARAM);

    let mut custom_fields = wf_types::Metadata::new();
    if policy.manual_gate {
        custom_fields.insert(MANUAL_GATE_KEY.to_string(), Value::Bool(true));
        // Wider consent scopes are opt-in metadata for the approval layer.
        // `per_call` is the default and adds nothing, so today's behaviour is
        // byte-for-byte unchanged; the approval coordinator reads this to
        // remember one grant per target/execution instead of asking again.
        if config.grant_scope != wf_integration::ComputerGrantScope::PerCall {
            custom_fields.insert(
                "approval_scope".to_string(),
                Value::String(config.grant_scope.as_str().to_string()),
            );
        }
    }
    // Driver hints that downstream policy needs and that the generic MCP tool
    // shape drops. Absent hints stay absent: a missing value never reads as
    // "safe".
    if let Some(annotations) = info.annotations.as_ref() {
        if let Some(idempotent) = annotations.idempotent {
            custom_fields.insert("idempotent".to_string(), Value::Bool(idempotent));
        }
        if let Some(open_world) = annotations.open_world {
            custom_fields.insert("open_world".to_string(), Value::Bool(open_world));
        }
    }

    let tool = Tool {
        id: computer_tool_id(&info.name),
        name: computer_tool_id(&info.name),
        description: info
            .description
            .clone()
            .unwrap_or_else(|| format!("Desktop tool '{}'", info.name)),
        tool_type: ToolType::Stateless,
        parameters: Some(parameters),
        metadata: Some(ToolMetadata {
            category: Some("computer".to_string()),
            tags: Some(vec![
                "computer".to_string(),
                "desktop".to_string(),
                info.name.clone(),
            ]),
            documentation_url: None,
            custom_fields: (!custom_fields.is_empty()).then_some(custom_fields),
            risk_level: Some(policy.risk),
            auto_approvable: None,
            create_checkpoint: None,
            exposure: Some(exposure),
        }),
        config: Some(json!({
            "computer_tool": info.name,
            "session_bound": declares_session(info),
        })),
        enabled: Some(true),
        strict: None,
        default_timeout_ms: None,
    };
    (tool, policy)
}

/// Whether the driver declares a `session` input for this tool. Read from the
/// advertised schema rather than a list, so a driver release that adds or
/// drops the field is followed instead of contradicted.
fn declares_session(info: &McpToolInfo) -> bool {
    info.input_schema
        .as_ref()
        .and_then(|schema| schema.get("properties"))
        .and_then(|properties| properties.get(SESSION_PARAM))
        .is_some()
}

fn computer_handler(
    driver: &ComputerDriver,
    tool_id: &str,
    call: HandlerFacts,
) -> StatelessAsyncHandler {
    let driver = driver.clone();
    let tool_id = tool_id.to_string();
    Arc::new(move |parameters: Value, ctx| {
        let driver = driver.clone();
        let tool_id = tool_id.clone();
        let facts = call.clone();
        Box::pin(async move {
            let mut args = parameters;
            if let Some(object) = args.as_object_mut() {
                object.remove(SESSION_PARAM);
            }
            driver
                .call(ComputerCall {
                    tool: &facts.tool,
                    args,
                    execution_id: &ctx.execution_id,
                    accepts_session: facts.accepts_session,
                    input: facts.input,
                    retry_safe: facts.retry_safe,
                    cancellation: ctx.cancellation.clone(),
                })
                .await
                .map_err(|error| match error {
                    // Keep transport failures typed: their retryability is
                    // the honest one, and the tool id belongs to this tool.
                    ToolError::Timeout { timeout_ms, .. } => ToolError::Timeout {
                        tool_id: tool_id.clone(),
                        timeout_ms,
                    },
                    ToolError::Cancelled { .. } => ToolError::Cancelled {
                        tool_id: tool_id.clone(),
                    },
                    other => other,
                })
        })
    })
}

/// Facts captured once per registered tool.
#[derive(Clone)]
struct HandlerFacts {
    tool: String,
    accepts_session: bool,
    input: bool,
    retry_safe: bool,
}

/// Register every allowed driver tool as a native tool.
///
/// Denied tools are skipped entirely; hidden tools are registered but never
/// exposed unless the configuration allows them by name. Returns the number of
/// registered tools so startup logs can report the real catalogue size.
pub fn register_computer_tools(
    registry: &ToolRegistry,
    driver: &ComputerDriver,
    tools: &[McpToolInfo],
) -> usize {
    let config = driver.config().clone();
    let mut registered = 0;
    for info in tools {
        if !config.tool_allowed(&info.name) {
            tracing::debug!(tool = %info.name, "computer tool denied by configuration");
            continue;
        }
        let (tool, policy) = computer_tool(info, &config);
        // Replay is about whether re-issuing the same call is harmless, not
        // about how severe its effects are. A screenshot is the widest
        // information exposure and still safe to take twice; a click is mild
        // yet must never be repeated. The table owns the read-only cases and
        // the driver's idempotency hint owns the rest.
        let retry_safe = policy.replay
            || info
                .annotations
                .as_ref()
                .and_then(|annotations| annotations.idempotent)
                == Some(true);
        let facts = HandlerFacts {
            tool: info.name.clone(),
            accepts_session: declares_session(info),
            input: policy.input,
            retry_safe,
        };
        let handler = computer_handler(driver, &tool.id.clone(), facts);
        let tool_id = tool.id.clone();
        registry.register_tool(tool);
        registry.register_stateless_async_handler(&tool_id, handler);
        if exposure_for(policy, config.tool_explicitly_allowed(&info.name)) == ToolExposure::Hidden
        {
            tracing::debug!(
                tool = %info.name,
                "computer tool registered but hidden until [computer].allowTools names it"
            );
        }
        registered += 1;
    }
    registered
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::tool::ToolRiskLevel;

    fn info(name: &str, schema: Value) -> McpToolInfo {
        McpToolInfo {
            name: name.to_string(),
            description: Some(format!("{name} description")),
            input_schema: Some(schema),
            annotations: None,
        }
    }

    fn driver() -> ComputerDriver {
        let registry = Arc::new(crate::mcp::connection::McpServerRegistry::new());
        let manager = Arc::new(McpConnectionManager::new(registry));
        ComputerDriver::new(
            manager,
            "computer",
            ComputerConfig {
                enabled: true,
                ..ComputerConfig::default()
            },
        )
    }

    #[test]
    fn ids_are_namespaced() {
        assert_eq!(computer_tool_id("click"), "computer_click");
    }

    #[test]
    fn the_session_parameter_is_not_exposed_to_the_model() {
        let config = ComputerConfig::default();
        let (tool, _) = computer_tool(
            &info(
                "click",
                json!({
                    "type": "object",
                    "properties": {
                        "target": {"type": "object"},
                        "session": {"type": "string"},
                    },
                    "required": ["target", "session"],
                }),
            ),
            &config,
        );
        let parameters = tool.parameters.expect("parameters");
        assert!(parameters.properties.contains_key("target"));
        assert!(!parameters.properties.contains_key("session"));
        assert_eq!(parameters.required, vec!["target".to_string()]);
    }

    #[test]
    fn gated_tools_carry_the_manual_gate_marker() {
        let config = ComputerConfig::default();
        let (tool, policy) = computer_tool(&info("click", json!({"type": "object"})), &config);
        assert!(policy.manual_gate);
        let custom = tool
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.custom_fields.as_ref())
            .expect("custom fields");
        assert_eq!(
            custom.get(MANUAL_GATE_KEY).and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(
            tool.metadata.as_ref().and_then(|m| m.risk_level),
            Some(ToolRiskLevel::Execute)
        );
    }

    #[test]
    fn a_wider_grant_scope_is_exposed_as_approval_metadata() {
        let per_call = ComputerConfig::default();
        let (tool, _) = computer_tool(&info("click", json!({"type": "object"})), &per_call);
        let custom = tool
            .metadata
            .as_ref()
            .and_then(|m| m.custom_fields.as_ref())
            .expect("custom fields");
        assert!(!custom.contains_key("approval_scope"));

        let per_target = ComputerConfig {
            grant_scope: wf_integration::ComputerGrantScope::PerTarget,
            ..ComputerConfig::default()
        };
        let (tool, _) = computer_tool(&info("click", json!({"type": "object"})), &per_target);
        let custom = tool
            .metadata
            .as_ref()
            .and_then(|m| m.custom_fields.as_ref())
            .expect("custom fields");
        assert_eq!(
            custom.get("approval_scope").and_then(Value::as_str),
            Some("per_target")
        );
    }

    #[test]
    fn content_free_tools_carry_no_gate() {
        let config = ComputerConfig::default();
        let (tool, _) = computer_tool(&info("get_screen_size", json!({"type": "object"})), &config);
        assert!(tool
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.custom_fields.as_ref())
            .is_none());
    }

    #[test]
    fn hidden_tools_stay_hidden_unless_allowed_by_name() {
        let config = ComputerConfig::default();
        let (tool, _) = computer_tool(&info("run_script", json!({"type": "object"})), &config);
        assert_eq!(
            tool.metadata.as_ref().and_then(|m| m.exposure),
            Some(ToolExposure::Hidden)
        );
        let allowed = ComputerConfig {
            reveal_tools: vec!["run_script".to_string()],
            ..ComputerConfig::default()
        };
        let (tool, _) = computer_tool(&info("run_script", json!({"type": "object"})), &allowed);
        assert_eq!(
            tool.metadata.as_ref().and_then(|m| m.exposure),
            Some(ToolExposure::Discoverable)
        );
    }

    #[test]
    fn session_declaration_is_read_from_the_schema() {
        assert!(declares_session(&info(
            "click",
            json!({"type": "object", "properties": {"session": {"type": "string"}}})
        )));
        assert!(!declares_session(&info(
            "list_sessions",
            json!({"type": "object", "properties": {}})
        )));
    }

    #[test]
    fn registration_skips_denied_tools_and_counts_the_rest() {
        let registry = ToolRegistry::new();
        let driver = ComputerDriver::new(
            {
                let registry = Arc::new(crate::mcp::connection::McpServerRegistry::new());
                Arc::new(McpConnectionManager::new(registry))
            },
            "computer",
            ComputerConfig {
                enabled: true,
                deny_tools: vec!["kill_app".to_string()],
                ..ComputerConfig::default()
            },
        );
        let count = register_computer_tools(
            &registry,
            &driver,
            &[
                info("click", json!({"type": "object"})),
                info("kill_app", json!({"type": "object"})),
            ],
        );
        assert_eq!(count, 1);
        assert!(registry.get_tool("computer_click").is_some());
        assert!(registry.get_tool("computer_kill_app").is_none());
    }

    #[test]
    fn the_driver_handle_is_shareable() {
        let driver = driver();
        assert_eq!(driver.server(), "computer");
        assert_eq!(driver.config().call_timeout_ms, 60_000);
    }

    #[test]
    fn replay_is_decided_by_the_table_and_the_hint_not_by_risk() {
        // A snapshot is the widest information exposure and still safe to
        // re-take; its system-level risk says nothing about replay.
        for name in ["get_window_state", "get_desktop_state", "list_windows"] {
            let policy = static_policy(name).expect("observation in the table");
            assert!(
                policy.replay,
                "{name} must be replayable after a lost session"
            );
        }
        // A click is mild risk yet irreversible: only an explicit idempotency
        // claim from the driver may put it in the replay set.
        let click = static_policy("click").expect("click in the table");
        assert!(!click.replay);
        assert!(!static_policy("run_script").expect("hidden tool").replay);
    }

    #[test]
    fn a_partial_effect_is_a_partial_failure_even_without_an_error_code() {
        let result = json!({
            "content": [{"type": "text", "text": "moved the window, resize pending"}],
            "isError": true,
            "structuredContent": {"effect": "partial", "summary": "partially applied"},
        });
        let outcome = DriverOutcome::read(&result);
        assert!(outcome.error_code.is_none());
        assert_eq!(
            failure_code_for_outcome(&outcome),
            ToolFailureCode::PartialFailure
        );
    }

    #[test]
    fn a_refusal_without_partial_keeps_its_error_code() {
        let result = json!({
            "content": [],
            "isError": true,
            "structuredContent": {"effect": "refused", "code": "input_busy"},
        });
        let outcome = DriverOutcome::read(&result);
        assert_eq!(failure_code_for_outcome(&outcome), ToolFailureCode::Timeout);
    }

    #[tokio::test]
    async fn release_without_a_session_is_a_noop_with_a_marker() {
        let driver = driver();
        assert_eq!(driver.active_session_count(), 0);
        driver.release_execution("exec-no-session").await;
        let note = driver.last_release().expect("recorded");
        assert!(note.starts_with("inactive:"), "{note}");
        assert_eq!(driver.active_session_count(), 0);
    }

    #[test]
    fn cost_counts_only_visible_tools() {
        let config = ComputerConfig {
            deny_tools: vec!["kill_app".to_string()],
            ..ComputerConfig::default()
        };
        let tools = vec![
            info("click", json!({"type": "object"})),
            info("get_screen_size", json!({"type": "object"})),
            info("kill_app", json!({"type": "object"})),
            info("run_script", json!({"type": "object"})),
        ];
        let cost = estimate_computer_cost(&tools, &config);
        assert_eq!(cost.direct, 2);
        assert_eq!(cost.excluded, 2);
        assert!(cost.est_tokens > 0);
        let allowed = ComputerConfig {
            reveal_tools: vec!["run_script".to_string()],
            ..ComputerConfig::default()
        };
        let allowed_cost = estimate_computer_cost(&tools, &allowed);
        assert_eq!(allowed_cost.discoverable, 1);
    }
}
