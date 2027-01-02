use super::*;
use wf_plugin_sdk::HandlerKind;

pub struct ComponentNodeHandler {
    pub(crate) inner: Arc<ComponentPluginInner>,
    pub(crate) type_name: String,
}

pub struct ComponentToolExecutor {
    pub(crate) inner: Arc<ComponentPluginInner>,
    pub(crate) type_name: String,
}

pub struct ComponentEventHandler {
    pub(crate) inner: Arc<ComponentPluginInner>,
    pub(crate) event_type: String,
}

pub struct ComponentMiddlewareHandler {
    pub(crate) inner: Arc<ComponentPluginInner>,
    pub(crate) phase: String,
}

#[async_trait]
impl PluginNodeHandler for ComponentNodeHandler {
    async fn execute(&self, ctx: PluginExecutionContext) -> PluginResult<PluginNodeResult> {
        let input = super::super::shared::encode_call_input(&ctx, "node ctx")?;
        let output = invoke_component_dispatch(
            &self.inner,
            HandlerKind::Node.as_str(),
            &self.type_name,
            &input,
        )
        .await?;
        super::super::shared::decode_call_output(&output, "node result")
    }
}

#[async_trait]
impl PluginToolExecutor for ComponentToolExecutor {
    async fn execute(&self, ctx: PluginToolContext) -> PluginResult<PluginToolResult> {
        let mut ctx = ctx;
        ctx.config = wf_common::lock::read_ok(self.inner.runtime_config.read()).clone();
        let input = super::super::shared::encode_call_input(&ctx, "tool ctx")?;
        let output = invoke_component_dispatch(
            &self.inner,
            HandlerKind::Tool.as_str(),
            &self.type_name,
            &input,
        )
        .await?;
        super::super::shared::decode_call_output(&output, "tool result")
    }
}

#[async_trait]
impl PluginEventHandler for ComponentEventHandler {
    async fn handle(&self, event: PluginEventData) -> PluginResult<()> {
        let mut event = event;
        event.config = wf_common::lock::read_ok(self.inner.runtime_config.read()).clone();
        let input = super::super::shared::encode_call_input(&event, HandlerKind::Event.as_str())?;
        invoke_component_dispatch(
            &self.inner,
            HandlerKind::Event.as_str(),
            &self.event_type,
            &input,
        )
        .await?;
        Ok(())
    }
}

#[async_trait]
impl PluginMiddlewareHandler for ComponentMiddlewareHandler {
    async fn handle(&self, context: Value, next: NextFn) -> PluginResult<Value> {
        let input = super::super::shared::encode_call_input(&context, "middleware ctx")?;
        let output = invoke_component_dispatch(
            &self.inner,
            HandlerKind::Middleware.as_str(),
            &self.phase,
            &input,
        )
        .await?;
        super::super::shared::resolve_middleware_output(&output, &context, next).await
    }
}
