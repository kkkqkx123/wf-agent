// Transport facade and execution: gateway orchestration (with its request
// assembly child), HTTP client and shared error type.
pub mod auth;
pub mod auth_plugin;
pub mod decision;
// First-party provider-specific OAuth drivers (in-process, no cdylib).
pub mod codecs_plugin;
pub mod images_plugin;
pub mod provider_flows;
// Generic-to-concrete metrics adapter wired by the facade layer.
pub mod token_stream_adapter;

pub use auth_plugin::PluginAuthAdapter;
pub use codecs_plugin::PluginCodecAdapter;
pub use images_plugin::PluginImagesAdapter;
pub use llm_client::client::{FetchHook, LlmClient, LlmClientImpl};
pub use llm_client::dead_loop_detector::{
    DeadLoopDetectionResult, DeadLoopDetector, DeadLoopDetectorConfig,
};
pub use llm_client::stream;
pub use llm_client::stream::MessageStream;
pub use llm_client::token_stream;
pub use llm_client::TokenRecordingStream;
pub use llm_codec::CodecRegistry;
pub use llm_codec::{
    apply_anthropic, apply_gemini_generation_config, apply_openai_chat, apply_openai_responses,
    resolve_generation, validate_generation,
};
pub use llm_codec::{
    create_codec, AnthropicCodec, GeminiNativeCodec, LlmCodec, OpenaiChatCodec, OpenaiResponseCodec,
};
pub use llm_codec::{LlmError, LlmResult};
// Request assembly primitives shared with the API debug console: joining a
// base URL with a path and injecting auth/profile headers must not be
// reimplemented per host.
pub use llm_codec::{apply_auth_and_headers, endpoint_url};
pub use wf_llm_catalog::providers::{
    builtin_provider_definitions, builtin_provider_ids, register_builtin_providers,
    BUILTIN_AMAZON_BEDROCK_ID, BUILTIN_ANTHROPIC_ID, BUILTIN_ANT_LING_ID, BUILTIN_AZURE_ID,
    BUILTIN_BASETEN_ID, BUILTIN_CEREBRAS_ID, BUILTIN_CLOUDFLARE_AI_GATEWAY_ID,
    BUILTIN_CLOUDFLARE_WORKERS_AI_ID, BUILTIN_DEEPSEEK_ID, BUILTIN_FIREWORKS_ID, BUILTIN_GEMINI_ID,
    BUILTIN_GITHUB_COPILOT_ID, BUILTIN_GOOGLE_VERTEX_ID, BUILTIN_GROQ_ID, BUILTIN_HUGGINGFACE_ID,
    BUILTIN_KIMI_CODING_ID, BUILTIN_META_ID, BUILTIN_MINIMAX_CN_ID, BUILTIN_MINIMAX_ID,
    BUILTIN_MISTRAL_ID, BUILTIN_MOONSHOTAI_CN_ID, BUILTIN_MOONSHOTAI_ID, BUILTIN_NVIDIA_ID,
    BUILTIN_OLLAMA_ID, BUILTIN_OPENAI_CODEX_ID, BUILTIN_OPENAI_ID, BUILTIN_OPENAI_RESPONSES_ID,
    BUILTIN_OPENCODE_GO_ID, BUILTIN_OPENCODE_ID, BUILTIN_OPENROUTER_ID,
    BUILTIN_QWEN_TOKEN_PLAN_CN_ID, BUILTIN_QWEN_TOKEN_PLAN_ID,
    BUILTIN_QWEN_TOKEN_PLAN_INDIVIDUAL_ID, BUILTIN_TOGETHER_ID, BUILTIN_VERCEL_AI_GATEWAY_ID,
    BUILTIN_XAI_ID, BUILTIN_XIAOMI_ID, BUILTIN_XIAOMI_TOKEN_PLAN_AMS_ID,
    BUILTIN_XIAOMI_TOKEN_PLAN_CN_ID, BUILTIN_XIAOMI_TOKEN_PLAN_SGP_ID, BUILTIN_ZAI_CODING_CN_ID,
    BUILTIN_ZAI_ID, OPENCODE_CLIENT_HEADER, OPENCODE_CLIENT_NAME, OPENCODE_SESSION_HEADER,
};
// Provider namespace mapping helpers from the independent catalog crate.
// Model metadata itself is served by the runtime catalog snapshot
// (`LiteLlmCatalogService`); there is no process-wide metadata cache.
pub use llm_config::catalog::{apply_catalog_metadata, catalog_entry_for_profile};
pub use llm_config::profile::ProfileManager;
pub use llm_config::provider::{apply_provider_defaults, ProviderDefinitionRegistry};
pub use llm_config::{catalog, merge, profile, provider};
pub use llm_discovery as discovery;
pub use llm_discovery::{
    filter_models, filter_models_by_allowlist, filter_models_by_prefix, ModelCatalog,
    DEFAULT_MODELS_JSON_PATH, DEFAULT_MODELS_PATH,
};
pub use llm_gateway::{LlmGateway, RequestProbe};
pub use wf_llm_catalog::CatalogFetcher;
pub use wf_llm_catalog::{
    custom_litellm_of, litellm_provider_for, provider_mapping_for, resolve_litellm_namespace,
    trim_namespaces_for,
};
pub use wf_llm_catalog::{
    CatalogConfig, CatalogFetchOutcome, CatalogFetchRequest, CatalogRefreshOutcome, CatalogStatus,
    HttpCatalogFetcher, LiteLlmCatalogService, DEFAULT_LITELLM_CATALOG_URL,
};

/// Default local tokenizer for a model name, delegated to the token
/// crate's single OpenAI-family mapping
/// ([`llm_token::tokenizer::auto_encoding_for_model`]). Only models with a
/// public, stable BPE artifact resolve; unknown models and non-OpenAI
/// families keep the coefficient heuristic. The token crate owns the
/// prefix-boundary and namespace rules, so no host-side model table exists
/// beside it.
pub fn default_tokenizer_for_model(model: &str) -> Option<TokenizerSpec> {
    auto_encoding_for_model(model).map(|encoding| TokenizerSpec {
        kind: TokenizerKind::Tiktoken,
        encoding: Some(encoding),
        path: None,
        add_special_tokens: None,
    })
}

/// Merge a profile's token-estimation config with the model default
/// tokenizer.
///
/// An explicit `tiktoken`, `hf` or `heuristic` spec always wins and is
/// never rewritten from the model name. `auto` (and an absent spec)
/// resolves through [`default_tokenizer_for_model`]; when no default
/// exists the original configuration is kept, and an absent configuration
/// stays absent so unknown models keep their historical request shape.
pub fn resolve_token_estimation(
    model: &str,
    config: Option<&TokenEstimationConfig>,
) -> Option<TokenEstimationConfig> {
    let mut resolved = config.cloned().unwrap_or_default();
    let use_auto = resolved
        .tokenizer
        .as_ref()
        .map(|spec| spec.kind == TokenizerKind::Auto)
        .unwrap_or(true);
    if use_auto {
        if let Some(spec) = default_tokenizer_for_model(model) {
            resolved.tokenizer = Some(spec);
        }
    }
    if config.is_none() && resolved.tokenizer.is_none() {
        return None;
    }
    Some(resolved)
}

/// Resolve a profile's token-estimation config, including the model default
/// tokenizer for `auto`.
///
/// Request assembly uses this helper so every path (agent, workflow, chat,
/// API) applies the same model-to-tokenizer mapping. Keeping the resolution
/// here avoids duplicating model-name logic in each execution layer.
pub fn resolve_profile_token_estimation(
    profile: &llm_types::llm::LlmProfile,
) -> Option<TokenEstimationConfig> {
    resolve_token_estimation(&profile.model, profile.token_estimation.as_ref())
}

/// The estimator a request's local estimates must use: its request-level
/// `token_estimation` override (populated from the selected profile, see
/// [`resolve_profile_token_estimation`]) resolved through
/// [`TokenEstimator::from_config`], or the built-in defaults when absent.
/// Prompt and completion estimates recorded on the same track derive from
/// one estimator so calibration stays on a single scale.
pub fn estimator_for_request(request: &llm_types::llm::LlmRequest) -> TokenEstimator {
    request
        .token_estimation
        .as_ref()
        .map(TokenEstimator::from_config)
        .unwrap_or_default()
}
// Credential storage and provider-owned authentication: the gateway's
// optional auth registry, the store contract and the OAuth/login
// primitives hosts wire into it.
pub use llm_auth;
pub use llm_auth::{
    ApiKeyAuth, AuthContext, AuthMethod, AuthRegistry, AuthSurfaceInfo, Credential, CredentialInfo,
    CredentialStore, FileCredentialStore, MemoryCredentialStore, ModelAuth, OAuthAuth,
    OAuthCredential, OverlayAuthContext, ProviderAuth, ProxyCredential, ResolvedAuth,
    StdAuthContext,
};
pub use llm_message::helper::extract_text_content;
pub use llm_message::history_converter::{
    convert_assistant_message, convert_to_text_mode, convert_tool_result_message,
    render_tool_calls, render_tool_result,
};
pub use llm_message::history_text::{summarize_counts, to_plain_text};
pub use llm_message::transform::{transform_for_target, TransformTarget, MAX_TOOL_CALL_ID_LEN};
pub use llm_message::{helper, history_converter, history_text, message_builder, transform};
pub use llm_proxy as proxy;
pub use llm_proxy::{compose_proxy_url, credential_key, has_userinfo, reject_userinfo};
pub use llm_token::count;
pub use llm_token::count::{
    estimate_image_tokens, estimate_image_tokens_with, estimate_message_tokens,
    estimate_message_tokens_with, estimate_messages, estimate_messages_with,
    estimate_request_tokens, estimate_request_tokens_detailed, estimate_request_tokens_with,
    estimate_tool_declarations, estimate_tool_declarations_with, EstimateSummary,
};
pub use llm_token::estimation;
pub use llm_token::estimation::TokenEstimator;
pub use llm_token::pricing;
pub use llm_token::pricing::{
    compute_baseline_cost, compute_cache_savings, compute_cost, CacheTokenScope, TokenCost,
    TokenPricing, TokenPricingTier,
};
pub use llm_token::tokenizer;
pub use llm_token::tokenizer::{
    auto_encoding_for_model, backend_available, resolve_tokenizer, resolve_tokenizer_checked,
    resolve_tokenizer_checked_for_model, resolve_tokenizer_for_model, Tokenizer, TokenizerError,
};
pub use llm_token::usage;
pub use llm_token::usage::{
    normalize_usage, token_accounting, LlmCallContext, LlmUsageReport, NormalizedUsage,
    ReasoningTokenScope, TokenAccounting,
};
pub use llm_types::llm::{
    TiktokenEncoding, TokenCountResult, TokenCountSource, TokenEstimationConfig, TokenizerKind,
    TokenizerSpec,
};
// Image generation capability (provider trait + OpenAI-compatible HTTP +
// mock), following the embedding/decision shape.
pub use llm_images;
pub use llm_images::{
    ImageData, ImageGenerationProvider, ImageModel, ImagesContext, ImagesOptions, ImagesResult,
    OpenAiCompatibleImagesProvider,
};
// Decision capability (OpenAI `/decisions` and Jev `/v1/systemone`),
// kept beside images so hosts use one `wf_llm` import for all abilities.
pub use decision::{
    AnyDecisionProvider, DecisionProfileRegistry, DecisionProtocol, DecisionProviderConfig,
    SharedDecisionProfileRegistry,
};
pub use llm_decision;
#[cfg(feature = "mock")]
pub use llm_decision::MockDecisionProvider;
pub use llm_decision::{
    BoxCoordinates, ChoiceProbability, ChoiceValue, ContentPart, DecisionAnswer, DecisionConfig,
    DecisionError, DecisionMessage, DecisionModelMetadata, DecisionProvider, DecisionQuestion,
    DecisionRequest, DecisionResponse, DecisionState, DecisionUsage, ImageAsset, MessageContent,
    MessageRole, NamedAnswer, NamedQuestion, ResolvedImage, ScoreLevel, ScoreProbability,
};
#[cfg(feature = "mock")]
pub use llm_images::{MockImageGenerationProvider, MockImagesStep};
pub use llm_tool_call::partial_json_parser;
pub use llm_tool_call::partial_json_parser::{
    parse_partial_json, recover_partial_json, PartialParseResult,
};
pub use llm_tool_call::tool::parser::{
    has_json_tool_calls, has_raw_json_tool_calls, has_xml_tool_calls, parse_from_text,
    parse_invoke_json_calls, parse_invoke_json_calls_detailed, parse_json_tool_calls,
    parse_partial, parse_raw_json_tool_calls, parse_xml_tool_calls, InvokeParseError, ParseFormat,
    ToolCallParseOptions,
};
pub use llm_tool_call::tool::protocol::{
    build_text_mode_system_content, extract_system_message, get_tool_call_parser_options,
    get_tool_protocol_templates, get_tool_usage_instructions, is_text_based_tool_mode,
    render_tool_declaration, render_tool_list_description, requires_prompt_tool_descriptions,
    ToolProtocolTemplateSet,
};
pub use llm_tool_call::tool::{parser, protocol};

// Test doubles now live in the shared llm-kit crate (llm-client, mock
// feature); re-exported so existing `wf_llm::mock` paths keep working.
#[cfg(feature = "mock")]
pub use llm_client::http_mock;
#[cfg(feature = "mock")]
pub use llm_client::mock;
#[cfg(feature = "mock")]
pub use mock::{LlmResponseSpec, MockLlmClient, MockMessageStream};

#[cfg(test)]
mod tokenizer_resolution_tests {
    use super::*;

    fn encoding_of(model: &str) -> Option<TiktokenEncoding> {
        default_tokenizer_for_model(model).and_then(|spec| spec.encoding)
    }

    #[test]
    fn model_default_mapping_follows_token_crate_rules() {
        assert_eq!(encoding_of("gpt-4o"), Some(TiktokenEncoding::O200kBase));
        assert_eq!(
            encoding_of("openai/gpt-4o-2024-08-06"),
            Some(TiktokenEncoding::O200kBase)
        );
        assert_eq!(
            encoding_of("gpt-4.1-mini"),
            Some(TiktokenEncoding::O200kBase)
        );
        assert_eq!(encoding_of("o3-mini"), Some(TiktokenEncoding::O200kBase));
        assert_eq!(
            encoding_of("gpt-4-turbo"),
            Some(TiktokenEncoding::Cl100kBase)
        );
        assert_eq!(
            encoding_of("gpt-3.5-turbo"),
            Some(TiktokenEncoding::Cl100kBase)
        );
        assert_eq!(
            encoding_of("text-embedding-3-small"),
            Some(TiktokenEncoding::Cl100kBase)
        );
    }

    #[test]
    fn boundary_and_alias_names_do_not_infer_a_tokenizer() {
        // Delimiter-boundary matching: a bare digit continuation is not a
        // match for the shorter family prefix.
        assert_eq!(encoding_of("gpt-50"), None);
        assert_eq!(encoding_of("o1x"), None);
        // Removed legacy model families have no tokenizer mapping and
        // fall back to the heuristic unless a profile configures a
        // tokenizer explicitly.
        for model in [
            "gpt-35",
            "codex-mini",
            "davinci-002",
            "babbage-002",
            "text-curie",
            "text-davinci-003",
            "code-davinci-002",
        ] {
            assert_eq!(encoding_of(model), None, "{model}");
        }
        assert_eq!(encoding_of("claude-sonnet-4"), None);
        assert_eq!(encoding_of("deepseek-chat"), None);
        assert_eq!(encoding_of("ft:gpt-4o:acme:custom"), None);
        assert_eq!(encoding_of("ft:gpt-4o-mini:acme:custom"), None);
    }

    #[test]
    fn explicit_spec_wins_and_auto_is_resolved() {
        let explicit = TokenEstimationConfig {
            tokenizer: Some(TokenizerSpec {
                kind: TokenizerKind::Hf,
                path: Some(std::path::PathBuf::from("/tmp/tokenizer.json")),
                ..Default::default()
            }),
            ..Default::default()
        };
        let resolved = resolve_token_estimation("gpt-4o", Some(&explicit)).expect("config");
        assert_eq!(
            resolved.tokenizer.map(|spec| spec.kind),
            Some(TokenizerKind::Hf)
        );

        let auto = TokenEstimationConfig {
            tokenizer: Some(TokenizerSpec {
                kind: TokenizerKind::Auto,
                ..Default::default()
            }),
            ..Default::default()
        };
        let resolved = resolve_token_estimation("gpt-4o", Some(&auto)).expect("config");
        assert_eq!(
            resolved.tokenizer.and_then(|spec| spec.encoding),
            Some(TiktokenEncoding::O200kBase)
        );

        // An explicit heuristic spec is never rewritten from the model name.
        let heuristic = TokenEstimationConfig {
            tokenizer: Some(TokenizerSpec {
                kind: TokenizerKind::Heuristic,
                ..Default::default()
            }),
            ..Default::default()
        };
        let resolved = resolve_token_estimation("gpt-4o", Some(&heuristic)).expect("config");
        assert_eq!(
            resolved.tokenizer.map(|spec| spec.kind),
            Some(TokenizerKind::Heuristic)
        );

        // Absent configuration stays absent when no default exists, and is
        // filled only on a token-crate match.
        assert!(resolve_token_estimation("deepseek-chat", None).is_none());
        assert!(resolve_token_estimation("gpt-35", None).is_none());
        assert!(resolve_token_estimation("gpt-4o", None).is_some());
        // An explicit auto on an unmapped model is kept verbatim.
        let resolved = resolve_token_estimation("gpt-35", Some(&auto)).expect("config");
        assert_eq!(
            resolved.tokenizer.map(|spec| spec.kind),
            Some(TokenizerKind::Auto)
        );
    }
}
