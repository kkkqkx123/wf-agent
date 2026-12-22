//! LLM, script and tool query APIs: direct LLM execution entry points plus
//! profile / provider / script / tool sibling modules.
//!
//! Everything runs through the shared `LlmGateway` of the context, so
//! profiles registered via `LlmProfileApi` are resolved exactly as they are
//! during workflow / agent executions. The API debug console (`probe`) is the
//! one exception: it needs the raw status, headers and body that the gateway
//! discards while decoding, and it must be able to send a non-chat request.
//! Requests that reference an unknown profile surface `ApiError::NotFound`;
//! malformed parameters are rejected with `ApiError::Validation`.

pub mod probe;

use futures::future::join_all;

use wf_execution_shared::middleware::llm::{apply_request, apply_response, text_fingerprint};
use wf_execution_shared::middleware::MiddlewarePurpose;
use wf_llm::MessageStream;
use wf_types::llm::{LlmRequest, LlmResult, TokenCountResult};

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

/// Migrate an imported history for a turn that moves to another profile.
///
/// The gateway migration is a clone-level no-op on the same model and
/// format, so callers apply it unconditionally once at the turn boundary
/// when both the previous and the target profile are known. Image
/// support is resolved from the target model's catalog entry (provider-
/// aware namespace, canonical fallback) rather than assumed.
pub fn migrate_history_for_profile_change(
    ctx: &ApiContext,
    history: &[wf_types::message::Message],
    previous_profile_id: Option<&str>,
    target_profile_id: &str,
) -> ApiResult<Vec<wf_types::message::Message>> {
    let gateway = &ctx.llm_gateway;
    let supports_image = gateway
        .profile_registry()
        .get(target_profile_id)
        .and_then(|profile| {
            let definition = profile
                .provider_id
                .as_deref()
                .and_then(|id| gateway.provider_registry().get(id));
            let namespace = match profile.provider_id.as_deref() {
                Some(id) => wf_llm::resolve_litellm_namespace(
                    id,
                    definition.as_ref().and_then(wf_llm::custom_litellm_of),
                ),
                None => None,
            };
            ctx.litellm_catalog
                .metadata_for_namespace(namespace, &profile.model)
        })
        .map(|metadata| metadata.supports_image())
        .unwrap_or(true);
    Ok(gateway.migrate_history_for_profile_with_image_support(
        history,
        previous_profile_id,
        target_profile_id,
        supports_image,
    )?)
}

/// Run a single LLM generation request.
pub async fn generate(ctx: &ApiContext, request: &LlmRequest) -> ApiResult<LlmResult> {
    if request.messages.is_empty() {
        return Err(ApiError::Validation(
            "LLM request must contain at least one message".into(),
        ));
    }
    // Direct calls share the plugin points with engine traffic: a title or a
    // single-shot helper gets the same shaping as a chat turn.
    let chain = ctx.middleware_chain();
    let shaped = apply_request(&chain, MiddlewarePurpose::SingleShot, 0, request).await;
    let request = shaped.0.as_ref();
    let mut result = ctx
        .llm_gateway
        .generate(request, None)
        .await
        .map_err(ApiError::from)?;
    let raw_text = result.content.clone().unwrap_or_default();
    let meta = wf_execution_shared::middleware::llm::LlmResponseMeta {
        model: (!result.model.is_empty()).then(|| result.model.clone()),
        prompt_tokens: result.usage.as_ref().map(|usage| usage.prompt_tokens),
        completion_tokens: result.usage.as_ref().map(|usage| usage.completion_tokens),
        raw_text_hash: text_fingerprint(&raw_text),
    };
    let (message, applied) = apply_response(
        &chain,
        MiddlewarePurpose::SingleShot,
        0,
        result.message.clone(),
        &meta,
    )
    .await;
    if applied {
        result.message = message;
        result.content = Some(raw_text_of(&result.message));
    }
    Ok(result)
}

/// Plain-text mirror of a message, matching what the gateway puts in
/// `LlmResult::content`.
fn raw_text_of(message: &wf_types::message::Message) -> String {
    wf_types::message::text_of_content(&message.content)
}

/// Run a single LLM generation followed by one bounded round of tool
/// executions (no second model round, no conversation persistence).
/// Only tools on `allowed_tools` ever execute; anything else the model
/// emits becomes an error. Backed by the shared single-shot primitive so
/// engine and API callers share one semantics.
pub async fn generate_with_tools_once(
    ctx: &ApiContext,
    request: &LlmRequest,
    allowed_tools: &[String],
    tool_options: Option<wf_types::tool::ToolExecutionOptions>,
    execution_id: &str,
) -> ApiResult<wf_execution_shared::SingleShotOutcome> {
    if request.messages.is_empty() {
        return Err(ApiError::Validation(
            "LLM request must contain at least one message".into(),
        ));
    }
    wf_execution_shared::generate_with_tools_once(
        &ctx.llm_gateway,
        &ctx.tool_registry,
        request,
        allowed_tools,
        tool_options,
        execution_id,
        None,
    )
    .await
    .map_err(ApiError::execution_with_source)
}

/// Run a single tool-free LLM generation. Requests that declare tools are
/// rejected; use `generate_with_tools_once` for tool-carrying calls.
/// Backed by the shared single-shot primitive so engine and API callers
/// share one semantics.
pub async fn generate_text(ctx: &ApiContext, request: &LlmRequest) -> ApiResult<LlmResult> {
    if request.messages.is_empty() {
        return Err(ApiError::Validation(
            "LLM request must contain at least one message".into(),
        ));
    }
    wf_execution_shared::generate_text_once(&ctx.llm_gateway, request, None)
        .await
        .map_err(ApiError::execution_with_source)
}

/// Run several LLM requests in parallel; fails fast on the first error.
pub async fn generate_batch(
    ctx: &ApiContext,
    requests: &[LlmRequest],
) -> ApiResult<Vec<LlmResult>> {
    if requests.is_empty() {
        return Err(ApiError::Validation(
            "LLM batch request list must not be empty".into(),
        ));
    }
    for (i, request) in requests.iter().enumerate() {
        if request.messages.is_empty() {
            return Err(ApiError::Validation(format!(
                "LLM request {i} must contain at least one message"
            )));
        }
    }
    let results = join_all(
        requests
            .iter()
            .map(|request| ctx.llm_gateway.generate(request, None)),
    )
    .await;
    let mut out = Vec::with_capacity(results.len());
    for result in results {
        out.push(result.map_err(ApiError::from)?);
    }
    Ok(out)
}

/// Start a streaming LLM generation. The caller consumes `MessageStream`
/// events (text deltas / final message / end).
pub async fn generate_stream(
    ctx: &ApiContext,
    request: &LlmRequest,
) -> ApiResult<Box<dyn MessageStream>> {
    if request.messages.is_empty() {
        return Err(ApiError::Validation(
            "LLM request must contain at least one message".into(),
        ));
    }
    ctx.llm_gateway
        .generate_stream(request, None)
        .await
        .map_err(Into::into)
}

/// Token count of a request without executing it. Explicit counting
/// contract: a provider count endpoint when the format offers one
/// (failures propagate to the caller), local estimation only when no
/// endpoint exists; the result always carries its source layer
/// (provider, local tokenizer with its id, or local heuristic).
pub async fn count_tokens(ctx: &ApiContext, request: &LlmRequest) -> ApiResult<TokenCountResult> {
    ctx.llm_gateway
        .count_tokens(request, None)
        .await
        .map_err(Into::into)
}

/// Generate images with the model bound to `profile_id`.
///
/// The gateway resolves the profile (provider defaults merged at
/// registration, auth applied per call) and posts to the profile's
/// `{base_url}/images/generations` endpoint with the OpenAI images
/// contract. An empty prompt is a validation error; an unknown profile
/// surfaces `NotFound` through the gateway error mapping.
pub async fn generate_images(
    ctx: &ApiContext,
    profile_id: &str,
    prompt: &str,
    options: &wf_llm::ImagesOptions,
) -> ApiResult<wf_llm::ImagesResult> {
    if prompt.is_empty() {
        return Err(ApiError::Validation(
            "image prompt must not be empty".into(),
        ));
    }
    ctx.llm_gateway
        .generate_images(profile_id, prompt, options)
        .await
        .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_llm::{LlmResponseSpec, MockLlmClient};
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;
    use wf_types::llm::LlmFormat;
    use wf_types::message::{Message, MessageContentValue, MessageRole};

    fn make_ctx() -> Arc<ApiContext> {
        Arc::new(ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        ))
    }

    fn user_message(text: &str) -> Message {
        Message {
            id: wf_types::Id::new(),
            role: MessageRole::User,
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

    fn request(profile_id: &str, text: &str) -> LlmRequest {
        LlmRequest {
            profile_id: profile_id.to_string(),
            messages: vec![user_message(text)],
            request_limits: None,
            generation: None,
            tools: None,
            tool_call_protocol: None,
            locked_tool_call_protocol: None,
            execution_id: Some("exec-llm".into()),
            stream: None,
            dead_loop_detection: None,
            timeout_ms: None,
            prompt_caching: None,
            token_estimation: None,
            cached_content: None,
            extra_headers: None,
            conversation: None,
        }
    }

    fn mock_profile(id: &str) -> wf_types::llm::LlmProfile {
        wf_types::llm::LlmProfile {
            id: id.to_string(),
            name: id.to_string(),
            format: LlmFormat::OpenaiChat,
            provider_id: None,
            model: "mock-model".to_string(),
            supported_thinking_levels: Vec::new(),
            api_key: Some("sk-test".into()),
            base_url: None,
            request_limits: None,
            generation: None,
            timeout: None,
            max_retries: None,
            retry_delay: None,
            headers: None,
            metadata: None,
            tool_call_protocol: None,
            custom_body: None,
            custom_body_enabled: None,
            query_params: None,
            stream_options: None,
            context_window_size: None,
            max_output_tokens: None,
            proxy: None,
            no_proxy: None,
            circuit_breaker: None,
            prompt_caching: None,
            token_estimation: None,
            auth: None,
            compat: None,
            identity: None,
            transport: None,
            ws: None,
            env: None,
        }
    }

    #[tokio::test]
    async fn generate_serves_mock_response() {
        let ctx = make_ctx();
        let mock = Arc::new(MockLlmClient::new());
        mock.script(LlmResponseSpec::text("hello from mock"));
        ctx.llm_gateway.register_mock("mock-profile", mock.clone());
        ctx.llm_gateway
            .register_profile(mock_profile("mock-profile"))
            .unwrap();

        let result = generate(&ctx, &request("mock-profile", "hi"))
            .await
            .unwrap();
        assert_eq!(result.content.as_deref(), Some("hello from mock"));
        assert_eq!(mock.recorded_count(), 1);
    }

    #[tokio::test]
    async fn generate_batch_runs_all_requests() {
        let ctx = make_ctx();
        let mock = Arc::new(MockLlmClient::new());
        mock.script(LlmResponseSpec::text("first"));
        mock.script(LlmResponseSpec::text("second"));
        ctx.llm_gateway.register_mock("mock-batch", mock.clone());
        ctx.llm_gateway
            .register_profile(mock_profile("mock-batch"))
            .unwrap();

        let results = generate_batch(
            &ctx,
            &[request("mock-batch", "a"), request("mock-batch", "b")],
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].content.as_deref(), Some("first"));
        assert_eq!(results[1].content.as_deref(), Some("second"));
        assert_eq!(mock.recorded_count(), 2);
    }

    #[tokio::test]
    async fn unknown_profile_is_not_found() {
        let ctx = make_ctx();
        let err = generate(&ctx, &request("no-such-profile", "hi"))
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            ApiError::Execution {
                category: crate::ApiErrorCategory::NotFound,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn empty_messages_are_rejected() {
        let ctx = make_ctx();
        let mut req = request("mock-profile", "hi");
        req.messages.clear();
        let err = generate(&ctx, &req).await.unwrap_err();
        assert!(matches!(err, ApiError::Validation(_)));

        let err = generate_batch(&ctx, &[]).await.unwrap_err();
        assert!(matches!(err, ApiError::Validation(_)));
    }

    #[tokio::test]
    async fn generate_stream_produces_final_message() {
        let ctx = make_ctx();
        let mock = Arc::new(MockLlmClient::new());
        mock.script(LlmResponseSpec::text("streamed reply"));
        ctx.llm_gateway.register_mock("mock-stream", mock.clone());
        ctx.llm_gateway
            .register_profile(mock_profile("mock-stream"))
            .unwrap();

        let mut stream = generate_stream(&ctx, &request("mock-stream", "hi"))
            .await
            .unwrap();

        let mut saw_final = false;
        while let Some(event) = stream.next().await {
            if let Ok(wf_types::llm::MessageStreamEvent::FinalMessage(msg)) = event {
                assert_eq!(
                    msg.message.content,
                    MessageContentValue::Text("streamed reply".to_string())
                );
                saw_final = true;
            }
        }
        assert!(saw_final, "stream must end with a final message");
    }
}
pub mod llm_auth;
pub mod llm_profile;
pub mod llm_provider;
pub mod script;
pub mod tool;
