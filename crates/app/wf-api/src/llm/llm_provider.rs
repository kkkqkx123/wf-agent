//! LLM provider definitions (connection templates) and model discovery.
//!
//! Provider definitions carry the connection defaults shared by multiple
//! profiles (base URL, auth, headers, model discovery) and reference one
//! wire-protocol format by name. Profiles point at them through
//! `LlmProfile::provider_id`; explicit profile fields win at registration
//! time. Model listing runs off the hot path through the gateway
//! `ModelCatalog` and never blocks profile registration: discovery
//! failures degrade to warnings.

use wf_types::llm::{LlmProfile, LlmProviderDefinition, ModelInfo};

use crate::infra::context::ApiContext;
use crate::infra::error::{not_found, ApiError, ApiErrorCategory, ApiResult};

/// Recompute a profile's effective thinking support and stamp it on a
/// clone. The catalog entry is resolved through the profile's provider
/// namespace (canonical lookup when the profile has no provider); the
/// stamping rule itself is the shared type-layer resolution, and the
/// result always replaces any stored value so stored JSON cannot
/// masquerade as computed support.
pub(crate) fn enrich_thinking_capabilities(ctx: &ApiContext, profile: &LlmProfile) -> LlmProfile {
    let mut enriched = profile.clone();
    let meta = match enriched.provider_id.as_deref() {
        Some(provider_id) => {
            let definition = ctx.llm_gateway.provider_registry().get(provider_id);
            let namespace = wf_llm::resolve_litellm_namespace(
                provider_id,
                definition.as_ref().and_then(wf_llm::custom_litellm_of),
            );
            ctx.litellm_catalog
                .metadata_for_namespace(namespace, &enriched.model)
        }
        None => ctx.litellm_catalog.metadata_for(&enriched.model),
    };
    enriched.supported_thinking_levels =
        wf_types::llm::generation::effective_thinking_support(&enriched, meta.as_ref());
    enriched
}

/// List all registered provider definitions.
pub async fn list(ctx: &ApiContext) -> ApiResult<Vec<LlmProviderDefinition>> {
    Ok(ctx.llm_gateway.provider_registry().list())
}

/// Get one provider definition by id.
pub async fn get(ctx: &ApiContext, id: &str) -> ApiResult<LlmProviderDefinition> {
    ctx.llm_gateway
        .provider_registry()
        .get(id)
        .ok_or_else(|| not_found("provider", id))
}

/// Register (or replace) a provider definition. Cached gateway clients
/// are evicted so profiles referencing it pick up the new defaults.
pub async fn create(ctx: &ApiContext, definition: &LlmProviderDefinition) -> ApiResult<()> {
    if definition.id.trim().is_empty() {
        return Err(ApiError::Validation("provider id must not be empty".into()));
    }
    if let wf_types::llm::LlmFormat::Custom(name) = &definition.format {
        if name.trim().is_empty() {
            return Err(ApiError::Validation(format!(
                "provider '{}' format must not be empty",
                definition.id
            )));
        }
    }
    ctx.llm_gateway
        .register_provider_definition(definition.clone())
        .map_err(ApiError::from)?;
    ctx.litellm_catalog
        .set_trim_namespaces(catalog_trim_namespaces(ctx));
    Ok(())
}

/// Remove a provider definition and evict cached clients. Profiles that
/// referenced it keep their merged snapshot.
pub async fn delete(ctx: &ApiContext, id: &str) -> ApiResult<()> {
    let result = ctx
        .llm_gateway
        .remove_provider_definition(id)
        .map(|_| ())
        .ok_or_else(|| not_found("provider", id));
    if result.is_ok() {
        ctx.litellm_catalog
            .set_trim_namespaces(catalog_trim_namespaces(ctx));
    }
    result
}

/// List the models advertised by a provider definition.
///
/// The effective API key prefers the default profile and falls back to any
/// profile referencing the provider; definitions without remote discovery return
/// without using it. Discovery failures surface as errors to the caller;
/// assembly-time checks degrade them to warnings instead.
/// Collect stored proxy credentials for every distinct proxy route in use.
///
/// Keys follow the shared route-derived naming so discovery composes the
/// transient address without reading the store itself. Missing entries mean
/// anonymous routes and are simply absent from the map.
async fn proxy_creds(
    ctx: &ApiContext,
) -> std::collections::HashMap<String, wf_llm::ProxyCredential> {
    let Some(registry) = ctx.llm_gateway.auth_registry() else {
        return Default::default();
    };
    let mut routes = std::collections::HashSet::new();
    for definition in ctx.llm_gateway.provider_registry().list() {
        if let Some(proxy) = definition.proxy.as_deref() {
            routes.insert(proxy.to_string());
        }
    }
    for profile in ctx.llm_gateway.profile_registry().list() {
        if let Some(proxy) = profile.proxy.as_deref() {
            routes.insert(proxy.to_string());
        }
    }
    let mut out = std::collections::HashMap::new();
    for route in routes {
        let key = wf_llm::credential_key(&route);
        if let Ok(Some(credential)) = registry.store().read(&key).await {
            if let Ok(proxy) = credential.as_proxy() {
                out.insert(key, proxy.clone());
            }
        }
    }
    out
}

/// Effective API key for one provider: the default profile wins when it
/// references the provider, otherwise any referencing profile supplies it.
/// This keeps multi-profile providers deterministic instead of depending
/// on registry iteration order.
fn api_key_for_provider(ctx: &ApiContext, provider_id: &str) -> Option<String> {
    let registry = ctx.llm_gateway.profile_registry();
    let default_key = registry
        .get_default()
        .filter(|default| default.provider_id.as_deref() == Some(provider_id))
        .and_then(|default| default.api_key);
    if default_key.is_some() {
        return default_key;
    }
    registry
        .list()
        .into_iter()
        .find(|p| p.provider_id.as_deref() == Some(provider_id))
        .and_then(|p| p.api_key)
}

/// Effective API keys by provider with the same default-wins rule, so
/// aggregate refreshes agree with single-provider listings.
fn api_keys_by_provider(ctx: &ApiContext) -> std::collections::HashMap<String, String> {
    let registry = ctx.llm_gateway.profile_registry();
    let mut out = std::collections::HashMap::new();
    for profile in registry.list() {
        if let (Some(provider_id), Some(api_key)) = (profile.provider_id, profile.api_key) {
            out.entry(provider_id).or_insert(api_key);
        }
    }
    if let Some(default) = registry.get_default() {
        if let (Some(provider_id), Some(api_key)) = (default.provider_id, default.api_key) {
            out.insert(provider_id, api_key);
        }
    }
    out
}

/// Force a live discovery round for one provider, bypassing the cache.
/// Populates the shared cache so the next cached read reuses the result.
async fn list_models_cached_inner(
    ctx: &ApiContext,
    provider_id: &str,
    force_refresh: bool,
) -> ApiResult<Vec<ModelInfo>> {
    let definition = get(ctx, provider_id).await?;
    let api_key = api_key_for_provider(ctx, provider_id);
    let proxy_creds = proxy_creds(ctx).await;
    ctx.llm_gateway
        .model_catalog()
        .list_models_cached(&definition, api_key.as_deref(), &proxy_creds, force_refresh)
        .await
        .map_err(ApiError::from)
}

/// Catalog fallback listing for one provider: the trimmed runtime
/// snapshot models for the provider's LiteLLM namespace (empty when the
/// provider has no namespace or the snapshot holds none).
fn catalog_fallback_models(
    ctx: &ApiContext,
    definition: &LlmProviderDefinition,
    provider_id: &str,
) -> Vec<ModelInfo> {
    let namespace =
        wf_llm::resolve_litellm_namespace(provider_id, wf_llm::custom_litellm_of(definition));
    match namespace {
        Some(namespace) => ctx.litellm_catalog.models_for_namespace(namespace),
        None => Vec::new(),
    }
}

/// Unified enriched listing for one provider.
///
/// Cached discovery supplies the id set; the catalog snapshot backfills
/// `context_window_size` and `max_output_tokens` gaps. Live values win,
/// explicit profile values are handled by the caller. When discovery is
/// disabled, fails, or returns no models, the catalog snapshot for the
/// provider namespace is the fallback listing; a discovery error with no
/// catalog coverage still surfaces. `force_refresh` bypasses the
/// discovery cache for one call and never triggers a catalog refresh.
pub async fn list_models_enriched(
    ctx: &ApiContext,
    provider_id: &str,
    force_refresh: bool,
) -> ApiResult<Vec<ModelInfo>> {
    let definition = get(ctx, provider_id).await?;
    match list_models_cached_inner(ctx, provider_id, force_refresh).await {
        Ok(models) if !models.is_empty() => {
            Ok(enrich_with_static(ctx, &definition, provider_id, models))
        }
        Ok(_) => Ok(catalog_fallback_models(ctx, &definition, provider_id)),
        Err(error) => {
            let fallback = catalog_fallback_models(ctx, &definition, provider_id);
            if fallback.is_empty() {
                Err(error)
            } else {
                Ok(fallback)
            }
        }
    }
}

/// Unified enriched listing across all registered providers.
///
/// Transactional in the reporting sense: one unreachable endpoint never
/// blocks the rest; failures are omitted here and warned by the caller.
/// Single-provider callers needing the error should use
/// [`list_models_enriched`] instead.
pub async fn list_all_models_enriched(
    ctx: &ApiContext,
    force_refresh: bool,
) -> ApiResult<std::collections::HashMap<String, Vec<ModelInfo>>> {
    let definitions = ctx.llm_gateway.provider_registry().list();
    let mut out = std::collections::HashMap::new();
    for definition in &definitions {
        match list_models_enriched(ctx, &definition.id, force_refresh).await {
            Ok(models) => {
                out.insert(definition.id.clone(), models);
            }
            Err(e) => {
                tracing::warn!(
                    provider = %definition.id,
                    "unified model listing skipped provider: {e}"
                );
            }
        }
    }
    Ok(out)
}

/// Backfill discovery gaps from the catalog snapshot in one batch.
fn enrich_with_static(
    ctx: &ApiContext,
    definition: &LlmProviderDefinition,
    provider_id: &str,
    mut models: Vec<ModelInfo>,
) -> Vec<ModelInfo> {
    let needs_static = models
        .iter()
        .any(|m| m.context_window_size.is_none() || m.max_output_tokens.is_none());
    if !needs_static {
        return models;
    }
    let custom = wf_llm::custom_litellm_of(definition);
    let namespace = wf_llm::resolve_litellm_namespace(provider_id, custom);
    let pairs: Vec<(Option<&str>, &str)> =
        models.iter().map(|m| (namespace, m.id.as_str())).collect();
    let metas = ctx.litellm_catalog.metadata_for_namespaces(&pairs);
    let mut by_id = std::collections::HashMap::new();
    for meta in metas {
        by_id.insert(meta.id.clone(), meta);
    }
    for model in &mut models {
        if let Some(meta) = by_id.get(&model.id) {
            if model.context_window_size.is_none() {
                model.context_window_size = meta.context_window;
            }
            if model.max_output_tokens.is_none() {
                model.max_output_tokens = meta.max_output_tokens;
            }
        }
    }
    models
}

/// List the models advertised by a provider, credential-filtered.
///
/// Same key resolution as [`list_models`], then `predicate` keeps only the
/// entries the logged-in credential may use (allow-list, prefix, or
/// subscription flag closed over by the caller). The predicate is a plain
/// function so no trait object crosses the API boundary.
pub async fn list_models_filtered(
    ctx: &ApiContext,
    provider_id: &str,
    predicate: impl Fn(&ModelInfo) -> bool,
) -> ApiResult<Vec<ModelInfo>> {
    let models = list_models_enriched(ctx, provider_id, false).await?;
    Ok(wf_llm::filter_models(models, predicate))
}

/// List the models advertised by a provider, restricted to an allow-list.
///
/// Convenience over [`list_models_filtered`] for the credential-filtering
/// shape where the login owns an explicit set of model ids. An empty
/// allow-list yields an empty listing.
pub async fn list_models_for_allowlist(
    ctx: &ApiContext,
    provider_id: &str,
    allowed: &std::collections::HashSet<String>,
) -> ApiResult<Vec<ModelInfo>> {
    let models = list_models_enriched(ctx, provider_id, false).await?;
    Ok(wf_llm::filter_models_by_allowlist(models, allowed))
}

/// Refresh the model listings of every registered provider at once.
///
/// Transactional in the reporting sense: every provider yields an entry,
/// successes carry the discovered models and failures carry the discovery
/// error. Callers degrade failures to warnings; one unreachable endpoint
/// never blocks the rest.
pub async fn refresh_all(
    ctx: &ApiContext,
) -> ApiResult<std::collections::HashMap<String, Result<Vec<ModelInfo>, String>>> {
    let definitions = ctx.llm_gateway.provider_registry().list();
    let api_keys = api_keys_by_provider(ctx);
    let proxy_creds = proxy_creds(ctx).await;
    let refreshed = ctx
        .llm_gateway
        .model_catalog()
        .refresh_all(&definitions, &api_keys, &proxy_creds)
        .await;
    Ok(refreshed
        .into_iter()
        .map(|(id, result)| (id, result.map_err(|e| e.to_string())))
        .collect())
}

/// Refresh every provider listing, then credential-filter the successes.
///
/// Same reporting as [`refresh_all`], with `predicate` applied to each
/// successful listing. Failures pass through untouched so callers can warn
/// per provider instead of failing the whole refresh.
pub async fn refresh_filtered(
    ctx: &ApiContext,
    predicate: impl Fn(&ModelInfo) -> bool,
) -> ApiResult<std::collections::HashMap<String, Result<Vec<ModelInfo>, String>>> {
    let definitions = ctx.llm_gateway.provider_registry().list();
    let api_keys = api_keys_by_provider(ctx);
    let proxy_creds = proxy_creds(ctx).await;
    let refreshed = ctx
        .llm_gateway
        .model_catalog()
        .refresh_filtered(&definitions, &api_keys, &proxy_creds, predicate)
        .await;
    Ok(refreshed
        .into_iter()
        .map(|(id, result)| (id, result.map_err(|e| e.to_string())))
        .collect())
}

/// Assembly-time check of a profile against its provider catalog.
///
/// - Discovery failure: warn and proceed, never block registration.
/// - Model missing from a non-empty catalog: warn (stale or custom model).
/// - Catalog entry carries `context_window_size`/`max_output_tokens` while
///   the profile has none: backfill the missing gaps and return the enriched
///   profile. The unified enriched listing already merges live discovery
///   with the static LiteLLM table, so no second lookup is needed;
///   `format` is never auto-filled.
pub async fn assemble_check(ctx: &ApiContext, profile: &LlmProfile) -> LlmProfile {
    let mut enriched = enrich_thinking_capabilities(ctx, profile);
    let Some(provider_id) = profile.provider_id.as_deref() else {
        return enriched;
    };
    let models = match list_models_enriched(ctx, provider_id, false).await {
        Ok(models) => models,
        Err(e) => {
            tracing::warn!(
                profile_id = %profile.id,
                provider = %provider_id,
                "model discovery failed, skipping assembly check: {e}"
            );
            return enriched;
        }
    };
    if !models.is_empty() && !models.iter().any(|m| m.id == profile.model) {
        tracing::warn!(
            profile_id = %profile.id,
            provider = %provider_id,
            model = %profile.model,
            "model not advertised by provider catalog"
        );
    }
    if let Some(entry) = models.iter().find(|m| m.id == profile.model) {
        if enriched.context_window_size.is_none() {
            enriched.context_window_size = entry.context_window_size;
        }
        if enriched.max_output_tokens.is_none() {
            enriched.max_output_tokens = entry.max_output_tokens;
        }
    }
    enriched
}

/// Trim namespaces for a catalog refresh: every built-in LiteLLM
/// namespace plus the `litellm_provider` declarations currently
/// registered on the gateway, so file-layer, plugin, and API-registered
/// custom providers join the trim set on the next refresh.
fn catalog_trim_namespaces(ctx: &ApiContext) -> std::collections::HashSet<String> {
    wf_llm::trim_namespaces_for(&ctx.llm_gateway.provider_registry().list())
}

/// Current runtime catalog status: availability, source, fetch time,
/// retained counts per namespace, and refresh bookkeeping. Statistics
/// only; the snapshot contents never leave through this view.
pub fn catalog_status(ctx: &ApiContext) -> wf_llm_catalog::CatalogStatus {
    ctx.litellm_catalog.status()
}

/// Refresh the runtime LiteLLM catalog synchronously and report the
/// outcome summary. The source URL comes from host configuration only;
/// callers cannot aim the refresh at an arbitrary address. A failed
/// refresh keeps the held snapshot serving and surfaces as an error.
/// Registered profiles are not rewritten: their catalog-derived fields
/// were filled at registration time and stay as configured.
pub async fn refresh_catalog(ctx: &ApiContext) -> ApiResult<wf_llm_catalog::CatalogRefreshOutcome> {
    let namespaces = catalog_trim_namespaces(ctx);
    ctx.litellm_catalog
        .refresh(&namespaces)
        .await
        .map_err(|error| {
            ApiError::execution_categorized(
                format!("LiteLLM catalog refresh failed: {error}"),
                ApiErrorCategory::ServiceUnavailable,
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashSet, VecDeque};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;

    const FIXTURE: &str = r#"{
        "gpt-4o": {
            "mode": "chat", "litellm_provider": "openai",
            "max_input_tokens": 128000, "max_output_tokens": 16384,
            "input_cost_per_token": 0.0000025, "output_cost_per_token": 0.00001
        },
        "openai/gpt-4o": {
            "mode": "chat", "litellm_provider": "openai",
            "max_input_tokens": 111000, "max_output_tokens": 16384
        },
        "custom/model-x": {
            "mode": "chat", "litellm_provider": "custom_ns",
            "max_input_tokens": 64000, "max_output_tokens": 8192
        }
    }"#;

    struct FixtureFetcher {
        bodies: Mutex<VecDeque<String>>,
        calls: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl wf_llm_catalog::CatalogFetcher for FixtureFetcher {
        async fn fetch(
            &self,
            _request: &wf_llm_catalog::CatalogFetchRequest,
        ) -> Result<wf_llm_catalog::CatalogFetchOutcome, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let text = self
                .bodies
                .lock()
                .expect("bodies lock")
                .pop_front()
                .unwrap_or_else(|| FIXTURE.to_string());
            Ok(wf_llm_catalog::CatalogFetchOutcome::Body {
                text,
                etag: None,
                last_modified: None,
            })
        }
    }

    async fn ctx_with_catalog() -> (Arc<ApiContext>, Arc<FixtureFetcher>) {
        let fetcher = Arc::new(FixtureFetcher {
            bodies: Mutex::new(VecDeque::from([FIXTURE.to_string(), FIXTURE.to_string()])),
            calls: AtomicUsize::new(0),
        });
        let service = wf_llm_catalog::LiteLlmCatalogService::with_fetcher(
            wf_llm_catalog::CatalogConfig::default(),
            fetcher.clone(),
        );
        service.set_trim_namespaces(HashSet::from(["openai".to_string()]));
        service.refresh_current().await.expect("initial refresh");
        let ctx = ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        )
        .with_litellm_catalog(Arc::new(service));
        (Arc::new(ctx), fetcher)
    }

    fn custom_provider(id: &str, namespace: &str) -> LlmProviderDefinition {
        LlmProviderDefinition {
            id: id.to_string(),
            name: None,
            description: None,
            base_url: None,
            default_headers: None,
            format: wf_types::llm::LlmFormat::OpenaiChat,
            model_discovery: None,
            api_version: None,
            metadata: Some(
                [("litellm_provider".to_string(), serde_json::json!(namespace))]
                    .into_iter()
                    .collect(),
            ),
            proxy: None,
            no_proxy: None,
            rate_limit: None,
            auth: None,
            compat: None,
            identity: None,
            transport: None,
            ws: None,
            env: None,
        }
    }

    #[tokio::test]
    async fn model_list_falls_back_to_catalog_without_refreshing_it() {
        let (ctx, fetcher) = ctx_with_catalog().await;
        assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);
        let definition = custom_provider("custom-openai", "openai");
        create(&ctx, &definition).await.expect("provider created");

        let models = list_models_enriched(&ctx, "custom-openai", true)
            .await
            .expect("catalog fallback listing");
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["gpt-4o"]);
        assert_eq!(models[0].context_window_size, Some(111_000));
        // The listing refresh parameter never triggers a catalog download.
        assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);

        // Creating a provider with an explicit declaration announces its
        // namespace, so the next explicit refresh retains it.
        let custom = custom_provider("custom-ns", "custom_ns");
        create(&ctx, &custom)
            .await
            .expect("custom provider created");
        let outcome = refresh_catalog(&ctx).await.expect("refresh succeeds");
        let wf_llm_catalog::CatalogRefreshOutcome::Updated {
            provider_counts, ..
        } = outcome
        else {
            panic!("expected Updated, got {outcome:?}");
        };
        assert_eq!(provider_counts.get("custom_ns"), Some(&1));
        assert_eq!(fetcher.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn static_enrichment_keeps_live_values_and_fills_gaps() {
        let (ctx, _fetcher) = ctx_with_catalog().await;
        let definition = custom_provider("custom-openai", "openai");
        let models = vec![wf_types::llm::ModelInfo {
            id: "gpt-4o".to_string(),
            name: None,
            context_window_size: Some(5_000),
            max_output_tokens: None,
            metadata: None,
        }];
        let enriched = enrich_with_static(&ctx, &definition, "custom-openai", models);
        assert_eq!(enriched[0].context_window_size, Some(5_000));
        assert_eq!(enriched[0].max_output_tokens, Some(16_384));
    }
}
