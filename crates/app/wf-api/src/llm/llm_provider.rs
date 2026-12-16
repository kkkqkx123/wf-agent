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
use crate::infra::error::{not_found, ApiError, ApiResult};

/// Catalog thinking-level constraint for a profile: `Some` when the
/// model catalog has an entry for the profile's model (a found entry
/// without reasoning restricts support to thinking-off), `None` when no
/// entry matches and only the codec wire capability constrains.
fn catalog_thinking_levels(
    ctx: &ApiContext,
    profile: &LlmProfile,
) -> Option<Vec<wf_types::llm::generation::ThinkingLevel>> {
    let meta = match profile.provider_id.as_deref() {
        Some(provider_id) => {
            let definition = ctx.llm_gateway.provider_registry().get(provider_id);
            let namespace = wf_llm::resolve_litellm_namespace(
                provider_id,
                definition.as_ref().and_then(wf_llm::custom_litellm_of),
            );
            wf_llm::model_metadata_for_namespace(namespace, &profile.model)
        }
        None => wf_llm::model_metadata(&profile.model),
    }?;
    if meta.thinking_levels.is_empty() {
        if meta.reasoning {
            None
        } else {
            Some(vec![wf_types::llm::generation::ThinkingLevel::None])
        }
    } else {
        Some(meta.thinking_levels)
    }
}

/// Recompute a profile's effective thinking support and stamp it on a
/// clone. The declaration layer reads the profile's own generation
/// config (never a request's), and the result always replaces any stored
/// value so stored JSON cannot masquerade as computed support.
pub(crate) fn enrich_thinking_capabilities(ctx: &ApiContext, profile: &LlmProfile) -> LlmProfile {
    let mut enriched = profile.clone();
    let catalog_levels = catalog_thinking_levels(ctx, profile);
    let thinking = enriched
        .generation
        .as_ref()
        .and_then(|generation| generation.thinking.as_ref());
    enriched.supported_thinking_levels =
        wf_types::llm::generation::resolve_supported_thinking_levels(
            &enriched.format,
            thinking,
            catalog_levels.as_deref(),
        );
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
    Ok(())
}

/// Remove a provider definition and evict cached clients. Profiles that
/// referenced it keep their merged snapshot.
pub async fn delete(ctx: &ApiContext, id: &str) -> ApiResult<()> {
    ctx.llm_gateway
        .remove_provider_definition(id)
        .map(|_| ())
        .ok_or_else(|| not_found("provider", id))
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

/// Unified enriched listing for one provider.
///
/// Cached discovery supplies the id set; the static table backfills
/// `context_window_size` and `max_output_tokens` gaps. Live values win,
/// explicit profile values are handled by the caller.
/// `force_refresh` bypasses the discovery cache for one call.
pub async fn list_models_enriched(
    ctx: &ApiContext,
    provider_id: &str,
    force_refresh: bool,
) -> ApiResult<Vec<ModelInfo>> {
    let definition = get(ctx, provider_id).await?;
    let models = list_models_cached_inner(ctx, provider_id, force_refresh).await?;
    Ok(enrich_with_static(&definition, provider_id, models))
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

/// Backfill discovery gaps from the static table in one batch.
fn enrich_with_static(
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
    let metas = wf_llm::model_metadata_for_namespaces(&pairs);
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
