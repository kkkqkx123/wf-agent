use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use wf_execution_shared::middleware::{
    MiddlewareEnvelope, MiddlewareError, MiddlewarePort, FIELD_BODY,
};

use wf_api::infra::handler_chain::{PluginHandlerSource, PluginNodeExecutor};
use wf_plugin::ContributionManager;

pub struct WfPluginHandlerSource {
    manager: Arc<ContributionManager>,
}

impl WfPluginHandlerSource {
    pub fn new(manager: Arc<ContributionManager>) -> Self {
        Self { manager }
    }
}

impl PluginHandlerSource for WfPluginHandlerSource {
    fn node_executor(&self, type_name: &str) -> Option<Arc<dyn PluginNodeExecutor>> {
        self.manager
            .get_node_handler(type_name)
            .map(|handler| Arc::new(WfPluginNodeExecutor(handler)) as Arc<dyn PluginNodeExecutor>)
    }

    fn plugin_node_types(&self) -> Vec<String> {
        self.manager
            .all_node_types()
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    fn llm_provider_names(&self) -> Vec<String> {
        self.manager
            .all_llm_providers()
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    fn event_handler_event_types(&self) -> Vec<String> {
        self.manager
            .all_event_handlers()
            .into_iter()
            .map(|(event_type, _)| event_type)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn middleware_port(&self) -> Option<Arc<dyn MiddlewarePort>> {
        Some(Arc::new(WfMiddlewarePort(self.manager.clone())))
    }

    fn cli_snapshot(&self) -> wf_types::cli::CliSnapshot {
        super::cli_snapshot::build_cli_snapshot(&self.manager)
    }
    fn workspace_directory_policies(&self) -> Vec<serde_json::Value> {
        self.manager.workspace_directory_snapshot()
    }

}

struct WfPluginNodeExecutor(Arc<dyn wf_plugin::PluginNodeHandler>);

#[async_trait]
impl PluginNodeExecutor for WfPluginNodeExecutor {
    async fn execute(
        &self,
        node_id: &str,
        inputs: &Value,
        config: &Value,
    ) -> wf_api::ApiResult<Value> {
        let ctx = wf_plugin::PluginExecutionContext {
            node_id: node_id.to_string(),
            inputs: inputs.clone(),
            config: config.clone(),
        };
        let result = self
            .0
            .execute(ctx)
            .await
            .map_err(wf_api::ApiError::execution_with_source)?;
        Ok(result.outputs)
    }
}

/// Adapter from the plugin-side onion chain to the engine-side port.
///
/// The chain (priority order, `next` threading, short-circuit) stays in
/// `wf_plugin`; this adapter only translates envelope <-> JSON and extracts
/// the rewritten body. Errors travel back as [`MiddlewareError`] so the
/// engine-side [`wf_execution_shared::middleware::MiddlewareChain`] applies
/// the single fallback policy instead of every call site inventing one.
/// Install the plugin middleware port process-wide.
///
/// Called once when the plugin engine is assembled: the engines that consume
/// the port (agent executor, workflow coordinators) are built before plugins
/// load, so they read the process-wide install instead of taking a
/// constructor parameter. Re-installing on a reload replaces the port.
pub fn install_middleware_port(manager: Arc<ContributionManager>) {
    wf_execution_shared::middleware::install_process_port(Arc::new(WfMiddlewarePort(manager)));
}

struct WfMiddlewarePort(Arc<ContributionManager>);

#[async_trait]
impl MiddlewarePort for WfMiddlewarePort {
    async fn apply(&self, envelope: MiddlewareEnvelope) -> Result<Value, MiddlewareError> {
        let point = envelope.point.clone();
        // No handler for this point: return the body untouched without paying
        // for a chain walk (the common case once plugins exist).
        if self.0.get_middleware(&point).is_empty() {
            return Ok(envelope.body);
        }
        let fallback = envelope.body.clone();
        let payload = envelope.to_payload();
        let out = self
            .0
            .run_middleware(&point, payload)
            .await
            .map_err(|error| MiddlewareError::failed(&point, error))?;
        // A guest that answers with a bare boolean (legacy protocol) means
        // "proceed, nothing rewritten"; only the envelope's `body` field is
        // rewritable.
        if out.is_boolean() {
            return Ok(fallback);
        }
        if let Some(body) = out.get(FIELD_BODY) {
            return Ok(body.clone());
        }
        if out.is_object() {
            return Ok(out);
        }
        tracing::warn!(
            point = point.as_str(),
            "middleware chain returned a payload without a `body` field; keeping the original body"
        );
        Ok(fallback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_execution_shared::middleware::{
        MiddlewareChain, MiddlewareEnvelope, MiddlewarePurpose, FIELD_BODY,
    };
    use wf_plugin::{ContributionRegistrar, NextFn, PluginMiddlewareHandler, PluginResult};
    use wf_types::enums::MiddlewarePhase;

    /// Rewrites the `body` of the envelope it receives, like a shaping plugin.
    struct BodyRewrite(Value);

    #[async_trait]
    impl PluginMiddlewareHandler for BodyRewrite {
        async fn handle(&self, context: Value, next: NextFn) -> PluginResult<Value> {
            let mut context = context;
            context[FIELD_BODY] = self.0.clone();
            next(context).await
        }
    }

    /// Answers with a bare boolean (legacy protocol): proceed, no rewrite.
    struct LegacyBoolean;

    #[async_trait]
    impl PluginMiddlewareHandler for LegacyBoolean {
        async fn handle(&self, _context: Value, _next: NextFn) -> PluginResult<Value> {
            Ok(Value::Bool(true))
        }
    }

    fn manager_with(handler: Arc<dyn PluginMiddlewareHandler>) -> Arc<ContributionManager> {
        let manager = Arc::new(ContributionManager::new());
        manager.start_registration_with_permissions("p1", vec![wf_plugin::PluginPermission::Tool]);
        manager
            .as_registrar()
            .register_middleware(MiddlewarePhase::BeforeToolExecution, 0, handler)
            .expect("middleware registers");
        manager
    }

    async fn apply(manager: Arc<ContributionManager>, body: Value) -> Value {
        let port = WfMiddlewarePort(manager);
        port.apply(MiddlewareEnvelope::new(
            MiddlewarePhase::BeforeToolExecution,
            MiddlewarePurpose::AgentIteration,
            body,
        ))
        .await
        .expect("port returns a body")
    }

    #[tokio::test]
    async fn envelope_body_travels_through_the_chain() {
        let manager = manager_with(Arc::new(BodyRewrite(serde_json::json!({"x": 2}))));
        assert_eq!(
            apply(manager, serde_json::json!({"x": 1})).await,
            serde_json::json!({"x": 2})
        );
    }

    #[tokio::test]
    async fn unregistered_point_returns_the_body_untouched() {
        let manager = manager_with(Arc::new(BodyRewrite(serde_json::json!({"x": 2}))));
        let port = WfMiddlewarePort(manager);
        let body = port
            .apply(MiddlewareEnvelope::new(
                // No handler registered for this point.
                MiddlewarePhase::AfterToolExecution,
                MiddlewarePurpose::AgentIteration,
                serde_json::json!({"x": 1}),
            ))
            .await
            .expect("port returns a body");
        assert_eq!(body, serde_json::json!({"x": 1}));
    }

    #[tokio::test]
    async fn legacy_boolean_answer_means_proceed_unchanged() {
        let manager = manager_with(Arc::new(LegacyBoolean));
        assert_eq!(
            apply(manager, serde_json::json!({"x": 1})).await,
            serde_json::json!({"x": 1})
        );
    }

    #[tokio::test]
    async fn installed_chain_reaches_the_registered_plugin() {
        // Drives the same path engines use: install the port, then run a point
        // through `MiddlewareChain::installed()`.
        let manager = manager_with(Arc::new(BodyRewrite(serde_json::json!({"x": 3}))));
        install_middleware_port(manager);
        let chain = MiddlewareChain::installed();
        let run = chain
            .run(MiddlewareEnvelope::new(
                MiddlewarePhase::BeforeToolExecution,
                MiddlewarePurpose::AgentIteration,
                serde_json::json!({"x": 1}),
            ))
            .await;
        assert!(run.applied);
        assert_eq!(run.body, serde_json::json!({"x": 3}));
        wf_execution_shared::middleware::clear_process_port();
    }
}
