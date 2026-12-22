use std::path::PathBuf;
use std::sync::Arc;

use wf_config::processor::llm_auth::{
    expand_auth_presets, transform_auth_providers, validate_auth_config,
};
use wf_config::processor::llm_profile::{
    transform_llm_profile, validate_llm_profile, validate_provider_definition,
};
use wf_llm::auth::{DeclaredFlow, DeclaredOAuth, DeclaredOAuthConfig, EnvApiKeyAuth};
use wf_llm::llm_auth::TokenRequestContentType;
use wf_llm::LlmGateway;
use wf_pricing::PricingResolver;
use wf_types::config::llm_auth::{AuthMethodConfig, AuthProviderConfig};

use crate::error::RuntimeResult;

use super::config::{CatalogRefreshConfig, LlmConfig};

/// Run the opt-in startup catalog fetch before profiles register, so the
/// registration-time metadata backfill observes the fetched snapshot.
/// Only an enabled `startup_refresh` blocks here; failures warn and keep
/// the empty snapshot so bootstrap continues in degraded mode.
pub async fn refresh_catalog_at_startup(
    catalog: &wf_llm_catalog::LiteLlmCatalogService,
    refresh: Option<&CatalogRefreshConfig>,
) {
    if !refresh.is_some_and(|config| config.is_enabled() && config.startup_refresh) {
        return;
    }
    log_catalog_refresh(catalog.refresh_current().await);
}

/// Spawn the configured periodic catalog refresh. Returns without
/// spawning when no positive interval is configured. Each run reuses the
/// trim namespace set currently announced on the service, so provider
/// registrations made after bootstrap join the next refresh. Failures only
/// warn: the held snapshot keeps serving, and the explicit refresh API
/// stays available. The task runs for the process lifetime alongside the
/// runtime.
pub fn spawn_catalog_refresh(
    catalog: Arc<wf_llm_catalog::LiteLlmCatalogService>,
    refresh: Option<&CatalogRefreshConfig>,
) {
    let Some(period) = refresh
        .and_then(|config| config.refresh_interval_secs)
        .filter(|secs| *secs > 0)
        .map(std::time::Duration::from_secs)
    else {
        return;
    };
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(period);
        // Startup refresh (when enabled) already covered the immediate
        // tick; wait a full period before the first repeat.
        ticker.tick().await;
        loop {
            ticker.tick().await;
            log_catalog_refresh(catalog.refresh_current().await);
        }
    });
}

fn log_catalog_refresh(result: Result<wf_llm_catalog::CatalogRefreshOutcome, String>) {
    match result {
        Ok(outcome) => {
            tracing::info!(outcome = ?outcome, "LiteLLM catalog refresh completed");
        }
        Err(error) => {
            tracing::warn!(error = %error, "LiteLLM catalog refresh failed; keeping the held snapshot");
        }
    }
}

/// Default credential store location: the user's home directory. Tokens
/// are a person's identity, not a project property, so the store follows
/// the user while endpoints and client ids stay in project config.
pub fn default_auth_store_path() -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".wf").join("auth.json")
}

/// Resolve the credential store path from configuration. A relative path
/// resolves against the project root when one is known.
fn resolve_store_path(configured: Option<&str>, project_root: Option<&std::path::Path>) -> PathBuf {
    match configured {
        Some(path) => {
            let candidate = PathBuf::from(path);
            if candidate.is_absolute() {
                candidate
            } else {
                match project_root {
                    Some(root) => root.join(candidate),
                    None => candidate,
                }
            }
        }
        None => default_auth_store_path(),
    }
}

/// Build the auth registry from the declared configuration: a file-backed
/// credential store (0600, atomic replace) plus one built-in auth surface
/// per declared provider. Plugins register additional surfaces on top of
/// the same registry after activation.
pub fn create_auth_registry(
    config: &wf_types::config::llm_auth::AuthConfig,
    project_root: Option<&std::path::Path>,
) -> RuntimeResult<Arc<wf_llm::AuthRegistry>> {
    let expanded = expand_auth_presets(&config.providers).map_err(|e| {
        crate::error::RuntimeError::Config(format!("Invalid LLM auth declaration: {e}"))
    })?;
    validate_auth_config(&expanded).map_err(|e| {
        crate::error::RuntimeError::Config(format!("Invalid LLM auth declaration: {e}"))
    })?;
    let providers = transform_auth_providers(&expanded, &std::collections::HashMap::new())
        .map_err(|e| {
            crate::error::RuntimeError::Config(format!("Invalid LLM auth declaration: {e}"))
        })?;

    let store_path = resolve_store_path(config.store_path.as_deref(), project_root);
    let store = Arc::new(wf_llm::FileCredentialStore::new(&store_path));
    let registry = wf_llm::AuthRegistry::new(store, Arc::new(wf_llm::StdAuthContext));
    // The preset marker is cleared by expansion, so the original
    // declaration supplies it for drivers selected by preset name.
    for (original, provider) in config.providers.iter().zip(providers.iter()) {
        registry.register_provider(
            &provider.id,
            provider_auth_surface(provider, original.preset.as_deref()),
        );
    }
    Ok(Arc::new(registry))
}

/// Turn one declaration into its provider auth surface. Presets backed by a
/// dedicated in-tree driver (`github-copilot`, `anthropic`, `meta-muse`)
/// resolve to that driver; everything else keeps the generic declaration
/// flow. Explicit endpoint fields still win inside each driver.
fn provider_auth_surface(
    provider: &AuthProviderConfig,
    preset: Option<&str>,
) -> wf_llm::ProviderAuth {
    match provider.method {
        AuthMethodConfig::ApiKey => EnvApiKeyAuth::provider_auth(
            provider.env.clone().unwrap_or_default(),
            provider.display_name.clone(),
        ),
        AuthMethodConfig::OAuth => {
            if let Some(driver) = provider_flow_surface(provider, preset) {
                return driver;
            }
            let flow = match provider.flow {
                Some(wf_types::config::llm_auth::OAuthFlowConfig::Pkce) => DeclaredFlow::Pkce,
                _ => DeclaredFlow::Device,
            };
            DeclaredOAuth::provider_auth(DeclaredOAuthConfig {
                display_name: provider.display_name.clone(),
                flow,
                is_subscription: provider.is_subscription.unwrap_or(false),
                device_authorization_url: provider.device_authorization_url.clone(),
                token_url: provider.token_url.clone().unwrap_or_default(),
                authorize_url: provider.authorize_url.clone(),
                client_id: provider.client_id.clone().unwrap_or_default(),
                scope: provider.scope.clone(),
                redirect_uri: provider.redirect_uri.clone(),
                loopback: provider.loopback.unwrap_or(false),
                token_content_type: match provider.token_content_type {
                    Some(wf_types::config::llm_auth::OAuthTokenContentTypeConfig::Json) => {
                        TokenRequestContentType::Json
                    }
                    _ => TokenRequestContentType::Form,
                },
                login_label: provider.login_label.clone(),
            })
        }
    }
}

/// Dedicated in-tree drivers selected by preset name. Returns `None` for
/// presets (and explicit declarations) served by the generic flow above.
fn provider_flow_surface(
    provider: &AuthProviderConfig,
    preset: Option<&str>,
) -> Option<wf_llm::ProviderAuth> {
    match preset {
        Some("github-copilot") => Some(wf_llm::provider_flows::GithubCopilotAuth::provider_auth(
            provider.display_name.clone(),
            provider.login_label.clone(),
            wf_llm::provider_flows::GithubCopilotParams::from_declared(
                provider.client_id.clone(),
                provider.scope.clone(),
            ),
        )),
        Some("anthropic") => Some(wf_llm::provider_flows::AnthropicAuth::provider_auth(
            provider.display_name.clone(),
            provider.login_label.clone(),
            wf_llm::provider_flows::AnthropicParams::from_declared(
                provider.authorize_url.clone(),
                provider.token_url.clone(),
                provider.client_id.clone(),
                provider.redirect_uri.clone(),
                provider.scope.clone(),
            ),
        )),
        Some("meta-muse") => Some(wf_llm::provider_flows::MetaMuseAuth::provider_auth(
            provider.display_name.clone(),
            provider.login_label.clone(),
            meta_muse_params(provider),
        )),
        _ => None,
    }
}

/// Build Meta driver params from the expanded declaration.
fn meta_muse_params(provider: &AuthProviderConfig) -> wf_llm::provider_flows::MetaMuseParams {
    wf_llm::provider_flows::MetaMuseParams::from_declared(
        provider.device_authorization_url.clone(),
        provider.token_url.clone(),
        provider.client_id.clone(),
    )
}

/// Create an empty LLM gateway (no providers, no profiles). Plugins are
/// activated against this gateway first so their codecs and provider
/// definitions land before file-layer profiles register.
///
/// `pricing` optionally attaches a pricing resolver so recorded token usage is
/// enriched with a computed cost before reaching the metrics sink.
/// `auth` optionally attaches the credential registry; profiles carrying an
/// auth reference then resolve stored keys and OAuth tokens per request.
pub fn create_llm_gateway(
    metrics: Option<&wf_metrics::MetricsRegistry>,
    pricing: Option<Arc<dyn PricingResolver>>,
    auth: Option<Arc<wf_llm::AuthRegistry>>,
) -> Arc<LlmGateway> {
    let gateway = LlmGateway::new();
    let gateway = match metrics {
        Some(registry) => gateway.with_token_metrics(Arc::new(
            wf_llm::token_stream_adapter::MetricsSinkAdapter::new(registry.token()),
        )),
        None => gateway,
    };
    let gateway = match pricing {
        Some(resolver) => gateway.with_pricing_resolver(resolver),
        None => gateway,
    };
    let gateway = match auth {
        Some(registry) => gateway.with_auth(registry),
        None => gateway,
    };
    Arc::new(gateway)
}

/// Register file-layer provider definitions and profiles on a gateway.
///
/// Built-in connection templates (`wf-llm`) register first as the static
/// baseline; file-layer definitions win on id collision. Profiles then
/// merge connection defaults once at registration time and fill missing
/// `context_window_size`/`max_output_tokens` from the runtime catalog
/// snapshot (best effort, provider-aware lookup with canonical fallback;
/// an empty snapshot simply leaves the gaps explicit config fills), so
/// the request hot path never merges again. The fill captures the
/// snapshot value at registration time: a later catalog refresh does not
/// rewrite registered profiles, whose derived fields cannot be told apart
/// from explicit configuration.
/// Costs are never filled here: the pricing resolver remains the single
/// cost path. Plugin codecs and providers must already be synced (fixed
/// startup order, no lazy backfill).
pub fn register_llm_config(
    gateway: &LlmGateway,
    catalog: &wf_llm_catalog::LiteLlmCatalogService,
    config: &LlmConfig,
) -> RuntimeResult<()> {
    // Static baseline: built-in providers never block file-layer config.
    // A builtin that fails to register is a programming error, but file
    // definitions must still land, so degrade to a warning.
    if let Err(e) = wf_llm::register_builtin_providers(gateway.provider_registry()) {
        tracing::warn!(error = %e, "failed to register built-in LLM providers");
    }
    for definition in &config.provider_definitions {
        validate_provider_definition(definition).map_err(|e| {
            crate::error::RuntimeError::Config(format!("Invalid LLM provider: {e}"))
        })?;
        gateway
            .register_provider_definition(definition.clone())
            .map_err(|e| {
                crate::error::RuntimeError::Config(format!("Failed to register LLM provider: {e}"))
            })?;
    }

    // Model metadata comes from the runtime catalog snapshot through a
    // provider-aware lookup: each local provider id resolves to its
    // upstream LiteLLM namespace (built-in mapping, custom declarations
    // win), falling back to the canonical short name. The fill is a
    // best-effort hint — explicit config always wins, and a snapshot that
    // has not loaded yet leaves the fields unset.
    let provider_mapping = wf_llm::provider_mapping_for(&config.provider_definitions);
    let namespace_of = |provider_id: Option<&str>| {
        provider_id.and_then(|id| provider_mapping.get(id).map(String::as_str))
    };

    for profile in &config.profiles {
        validate_llm_profile(profile)
            .map_err(|e| crate::error::RuntimeError::Config(format!("Invalid LLM profile: {e}")))?;
        let transformed = transform_llm_profile(profile, &std::collections::HashMap::new())
            .map_err(|e| crate::error::RuntimeError::Config(format!("Invalid LLM profile: {e}")))?;
        // Only fill what config leaves empty; costs never flow here (the
        // pricing resolver remains the single cost path). `format` is
        // never auto-filled: a mismatch only warns downstream.
        let mut with_catalog = transformed;
        let meta = catalog.metadata_for_namespace(
            namespace_of(with_catalog.provider_id.as_deref()),
            &with_catalog.model,
        );
        if let Some(meta) = &meta {
            // The lookup already selected the provider-specific entry,
            // so gaps fill directly from it.
            if with_catalog.context_window_size.is_none() {
                if let Some(window) = meta.context_window {
                    with_catalog.context_window_size = Some(window);
                }
            }
            if with_catalog.max_output_tokens.is_none() {
                if let Some(max_output) = meta.max_output_tokens {
                    with_catalog.max_output_tokens = Some(max_output);
                }
            }
        }
        // Effective thinking support is always recomputed (never
        // fill-only-if-missing) through the shared type-layer rule:
        // the deployer declaration or the catalog entry's constraint,
        // intersected with the codec wire capability.
        with_catalog.supported_thinking_levels =
            wf_types::llm::generation::effective_thinking_support(&with_catalog, meta.as_ref());
        validate_profile_tokenizer(&with_catalog)?;
        gateway.register_profile(with_catalog).map_err(|e| {
            crate::error::RuntimeError::Config(format!("Failed to register LLM profile: {e}"))
        })?;
    }
    // The gateway registry has no implicit default: the host picks one
    // explicitly — the configured id, else a literal `default` profile,
    // else the first configured profile (config order is deterministic).
    let registry = gateway.profile_registry();
    let explicit = config.default_profile_id.as_deref();
    let chosen = explicit.map(|id| Some(id.to_string())).unwrap_or_else(|| {
        if registry.has("default") {
            Some("default".to_string())
        } else {
            config.profiles.first().map(|profile| profile.id.clone())
        }
    });
    if let Some(default_id) = chosen {
        if !registry.has(&default_id) {
            return Err(crate::error::RuntimeError::Config(format!(
                "LLM default profile '{default_id}' is not registered"
            )));
        }
        registry.set_default(&default_id).map_err(|e| {
            crate::error::RuntimeError::Config(format!("Failed to set LLM default profile: {e}"))
        })?;
    }
    Ok(())
}

/// Validate the profile's tokenizer intent at startup.
///
/// An explicit (non-`auto`) spec is the deployer's stated intent for
/// exact local counting, so it must resolve now: a backend this build
/// did not compile, an unloadable HF file, or an invalid spec fails
/// startup naming the profile instead of silently degrading to the
/// heuristic at first request. `auto` (explicit or via the model
/// default mapping) stays best-effort: a failed resolution warns once
/// here and keeps the heuristic fallback.
fn validate_profile_tokenizer(profile: &wf_types::llm::LlmProfile) -> RuntimeResult<()> {
    let declared = profile
        .token_estimation
        .as_ref()
        .and_then(|config| config.tokenizer.as_ref());
    let explicit = declared.filter(|spec| spec.kind != wf_types::llm::TokenizerKind::Auto);
    if let Some(spec) = explicit {
        // An explicit heuristic spec states the opposite intent (no
        // local tokenizer), so its empty resolution is success.
        if spec.kind == wf_types::llm::TokenizerKind::Heuristic {
            return Ok(());
        }
        return match wf_llm::resolve_tokenizer_checked(Some(spec)) {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(crate::error::RuntimeError::Config(format!(
                "LLM profile '{}' requests tokenizer '{}' but it does not resolve to a local tokenizer",
                profile.id,
                spec.kind.as_str()
            ))),
            Err(error) => Err(crate::error::RuntimeError::Config(format!(
                "LLM profile '{}' requests tokenizer '{}' but it cannot be loaded: {error}",
                profile.id,
                spec.kind.as_str()
            ))),
        };
    }
    // Best-effort: the catalog-mapped default for this model, when one
    // exists. Failure warns and never blocks startup.
    if let Some(spec) = wf_llm::resolve_profile_token_estimation(profile)
        .and_then(|config| config.tokenizer)
        .filter(|spec| {
            !matches!(
                spec.kind,
                wf_types::llm::TokenizerKind::Auto | wf_types::llm::TokenizerKind::Heuristic
            )
        })
    {
        if let Err(error) = wf_llm::resolve_tokenizer_checked(Some(&spec)) {
            tracing::warn!(
                profile = %profile.id,
                error = %error,
                "auto-mapped tokenizer unavailable; falling back to the heuristic estimator"
            );
        }
    }
    Ok(())
}

pub fn init_llm_gateway(
    config: &LlmConfig,
    catalog: &wf_llm_catalog::LiteLlmCatalogService,
    metrics: Option<&wf_metrics::MetricsRegistry>,
    pricing: Option<Arc<dyn PricingResolver>>,
    auth: Option<Arc<wf_llm::AuthRegistry>>,
) -> RuntimeResult<Arc<LlmGateway>> {
    let gateway = create_llm_gateway(metrics, pricing, auth);
    register_llm_config(&gateway, catalog, config)?;
    Ok(gateway)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile_with_tokenizer(
        spec: Option<wf_types::llm::TokenizerSpec>,
    ) -> wf_types::llm::LlmProfile {
        wf_types::llm::LlmProfile {
            id: "tok-profile".to_string(),
            name: "tok".to_string(),
            format: wf_types::llm::LlmFormat::OpenaiChat,
            provider_id: None,
            model: "gpt-4o".to_string(),
            supported_thinking_levels: Vec::new(),
            api_key: None,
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
            token_estimation: spec.map(|tokenizer| wf_types::llm::TokenEstimationConfig {
                tokenizer: Some(tokenizer),
                ..Default::default()
            }),
            auth: None,
            compat: None,
            identity: None,
            transport: None,
            ws: None,
            env: None,
        }
    }

    #[test]
    fn explicit_tokenizer_spec_must_resolve_at_startup() {
        // Explicit intent that cannot resolve fails startup naming the
        // profile: no silent degradation to the heuristic.
        let invalid_tiktoken = profile_with_tokenizer(Some(wf_types::llm::TokenizerSpec {
            kind: wf_types::llm::TokenizerKind::Tiktoken,
            encoding: None,
            ..Default::default()
        }));
        let error = validate_profile_tokenizer(&invalid_tiktoken)
            .expect_err("explicit spec without encoding must fail")
            .to_string();
        assert!(error.contains("tok-profile"), "{error}");

        let missing_hf = profile_with_tokenizer(Some(wf_types::llm::TokenizerSpec {
            kind: wf_types::llm::TokenizerKind::Hf,
            path: Some(std::path::PathBuf::from("/definitely/not/a/tokenizer.json")),
            ..Default::default()
        }));
        let error = validate_profile_tokenizer(&missing_hf)
            .expect_err("explicit HF spec with a missing file must fail")
            .to_string();
        assert!(error.contains("tok-profile"), "{error}");

        // A present but unloadable HF file also fails at startup, not at
        // the first request.
        let corrupt = std::env::temp_dir().join("wf-agent-corrupt-tokenizer.json");
        std::fs::write(&corrupt, b"this is not a tokenizer file").expect("write fixture");
        let corrupt_hf = profile_with_tokenizer(Some(wf_types::llm::TokenizerSpec {
            kind: wf_types::llm::TokenizerKind::Hf,
            path: Some(corrupt.clone()),
            ..Default::default()
        }));
        let result = validate_profile_tokenizer(&corrupt_hf);
        let _ = std::fs::remove_file(&corrupt);
        let error = result
            .expect_err("explicit HF spec with an unloadable file must fail")
            .to_string();
        assert!(error.contains("tok-profile"), "{error}");
    }

    #[test]
    fn heuristic_and_auto_specs_never_block_startup() {
        let heuristic = profile_with_tokenizer(Some(wf_types::llm::TokenizerSpec {
            kind: wf_types::llm::TokenizerKind::Heuristic,
            ..Default::default()
        }));
        validate_profile_tokenizer(&heuristic).expect("heuristic intent passes");

        let auto = profile_with_tokenizer(Some(wf_types::llm::TokenizerSpec {
            kind: wf_types::llm::TokenizerKind::Auto,
            ..Default::default()
        }));
        validate_profile_tokenizer(&auto).expect("auto mapping is best-effort");

        let unmapped = profile_with_tokenizer(None);
        validate_profile_tokenizer(&unmapped).expect("absent spec passes");
    }

    fn provider_with_preset(preset: &str) -> AuthProviderConfig {
        AuthProviderConfig {
            id: format!("{preset}-test"),
            method: AuthMethodConfig::OAuth,
            display_name: preset.to_owned(),
            login_label: None,
            env: None,
            flow: None,
            is_subscription: None,
            device_authorization_url: None,
            authorize_url: None,
            token_url: None,
            client_id: None,
            scope: None,
            redirect_uri: None,
            loopback: None,
            token_content_type: None,
            preset: Some(preset.to_owned()),
        }
    }

    /// Preset-backed providers resolve to their dedicated in-tree driver
    /// (external flow), not to the generic declaration flow.
    #[tokio::test]
    async fn preset_drivers_own_their_login_entry() {
        for preset in ["github-copilot", "anthropic", "meta-muse"] {
            let original = provider_with_preset(preset);
            let expanded = wf_types::config::llm_auth::expand_auth_preset(original.clone())
                .expect("preset expands");
            let surface = provider_auth_surface(&expanded, original.preset.as_deref());
            let flow = surface.oauth.expect("oauth surface");
            let login = flow.begin_login().await.expect("begin login");
            assert!(
                matches!(login, wf_llm::llm_auth::session::LoginFlow::External(_)),
                "{preset} must use its dedicated driver"
            );
        }
    }

    /// Unknown presets keep the generic declaration flow.
    #[tokio::test]
    async fn explicit_declaration_keeps_generic_device_flow() {
        let provider = AuthProviderConfig {
            device_authorization_url: Some("https://example.test/device".to_owned()),
            token_url: Some("https://example.test/token".to_owned()),
            client_id: Some("cid".to_owned()),
            flow: Some(wf_types::config::llm_auth::OAuthFlowConfig::Device),
            ..provider_with_preset("custom")
        };
        let surface = provider_auth_surface(&provider, None);
        let flow = surface.oauth.expect("oauth surface");
        let login = flow.begin_login().await;
        // No mock server backs the device start, so only the flow variant
        // is asserted here; the error itself proves the generic path ran.
        assert!(matches!(
            login,
            Err(wf_llm::llm_auth::AuthError::Transport(_))
                | Ok(wf_llm::llm_auth::session::LoginFlow::Device(_))
        ));
    }

    #[test]
    fn copilot_driver_params_prefer_explicit_fields() {
        let params = wf_llm::provider_flows::GithubCopilotParams::from_declared(
            Some("custom-id".to_owned()),
            None,
        );
        assert_eq!(params.client_id, "custom-id");
        assert_eq!(params.scope, wf_llm::provider_flows::GITHUB_COPILOT_SCOPE);
    }

    const CATALOG_FIXTURE: &str = r#"{
        "gpt-4o": {
            "mode": "chat", "litellm_provider": "openai",
            "max_input_tokens": 128000, "max_output_tokens": 16384,
            "input_cost_per_token": 0.0000025, "output_cost_per_token": 0.00001
        }
    }"#;

    struct FixedCatalogFetcher {
        outcome: Result<wf_llm_catalog::CatalogFetchOutcome, String>,
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl wf_llm_catalog::CatalogFetcher for FixedCatalogFetcher {
        async fn fetch(
            &self,
            _request: &wf_llm_catalog::CatalogFetchRequest,
        ) -> Result<wf_llm_catalog::CatalogFetchOutcome, String> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.outcome.clone()
        }
    }

    fn catalog_service_with(
        outcome: Result<wf_llm_catalog::CatalogFetchOutcome, String>,
    ) -> (
        wf_llm_catalog::LiteLlmCatalogService,
        Arc<FixedCatalogFetcher>,
    ) {
        let fetcher = Arc::new(FixedCatalogFetcher {
            outcome,
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let service = wf_llm_catalog::LiteLlmCatalogService::with_fetcher(
            wf_llm_catalog::CatalogConfig::default(),
            fetcher.clone(),
        );
        service.set_trim_namespaces(["openai".to_string()]);
        (service, fetcher)
    }

    fn catalog_body() -> Result<wf_llm_catalog::CatalogFetchOutcome, String> {
        Ok(wf_llm_catalog::CatalogFetchOutcome::Body {
            text: CATALOG_FIXTURE.to_string(),
            etag: None,
            last_modified: None,
        })
    }

    #[tokio::test]
    async fn startup_refresh_populates_snapshot_before_profile_registration() {
        let (catalog, fetcher) = catalog_service_with(catalog_body());
        let startup = CatalogRefreshConfig {
            startup_refresh: true,
            ..Default::default()
        };
        refresh_catalog_at_startup(&catalog, Some(&startup)).await;
        assert_eq!(fetcher.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(catalog.metadata_for("gpt-4o").is_some());

        let profile = profile_with_tokenizer(None);
        let config = LlmConfig {
            profiles: vec![profile],
            provider_definitions: Vec::new(),
            auth: Default::default(),
            catalog_refresh: Some(startup),
            default_profile_id: None,
        };
        let gateway =
            init_llm_gateway(&config, &catalog, None, None, None).expect("gateway registers");
        let registered = gateway
            .profile_registry()
            .get("tok-profile")
            .expect("profile registered");
        assert_eq!(registered.context_window_size, Some(128_000));
        assert_eq!(registered.max_output_tokens, Some(16_384));
    }

    #[tokio::test]
    async fn startup_refresh_skips_fetch_when_disabled() {
        let (catalog, fetcher) = catalog_service_with(catalog_body());
        refresh_catalog_at_startup(&catalog, None).await;
        let disabled = CatalogRefreshConfig {
            startup_refresh: false,
            refresh_interval_secs: Some(60),
            ..Default::default()
        };
        refresh_catalog_at_startup(&catalog, Some(&disabled)).await;
        assert_eq!(fetcher.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!catalog.status().available);
    }

    #[tokio::test]
    async fn startup_refresh_failure_keeps_bootstrap_degraded() {
        let (catalog, fetcher) = catalog_service_with(Err("upstream down".to_string()));
        let startup = CatalogRefreshConfig {
            startup_refresh: true,
            ..Default::default()
        };
        refresh_catalog_at_startup(&catalog, Some(&startup)).await;
        assert_eq!(fetcher.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(!catalog.status().available);
        assert_eq!(
            catalog.status().last_error.as_deref(),
            Some("upstream down")
        );
    }
}
