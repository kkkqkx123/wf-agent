//! LLM profile resource management.
//!
//! Backed by the shared `LlmGateway` profile registry, so profiles managed
//! through this API are the same profiles every LLM request resolves.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use wf_llm::profile::validate_profile;
use wf_types::llm::generation::LlmMaxTokenField;
use wf_types::llm::{LlmFormat, LlmProfile, LlmPromptCaching};

use crate::infra::context::ApiContext;
use crate::infra::error::{not_found, ApiError, ApiResult};

/// Mask placeholder used for exported API keys, so a masked export cannot
/// round-trip a key.
pub const MASKED_API_KEY: &str = "***HIDDEN***";

/// One point of an LLM profile template: a partial profile whose id/name/key
/// are filled by the caller at creation time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmProfileTemplate {
    pub name: String,
    pub description: String,
    pub profile: LlmProfile,
}

/// Profile filter.
#[derive(Debug, Clone, Default)]
pub struct LlmProfileFilter {
    pub id: Option<String>,
    pub name: Option<String>,
    pub format: Option<LlmFormat>,
    pub model: Option<String>,
}

/// Register a profile; errors with `AlreadyExists` when the id is taken.
///
/// Profiles with `provider_id` merge the referenced provider defaults
/// once here and run the catalog assembly check (warn-only, backfills
/// `context_window_size`).
pub async fn create(ctx: &ApiContext, profile: &LlmProfile) -> ApiResult<()> {
    if ctx.llm_gateway.profile_registry().has(&profile.id) {
        return Err(ApiError::already_exists("profile", &profile.id));
    }
    validate_profile(profile)?;
    crate::infra::config::validate_llm_profile(profile)?;
    let assembled = super::llm_provider::assemble_check(ctx, profile).await;
    let persisted = assembled.clone();
    ctx.llm_gateway.register_profile(assembled)?;
    // Runtime-managed profiles are durable: persist after registering, and
    // roll the registration back when the snapshot write fails so memory
    // and storage never disagree about what exists.
    let mut managed = load_api_managed(ctx).await;
    upsert_api_managed(&mut managed, persisted);
    if let Err(err) = save_api_managed(ctx, &managed).await {
        ctx.llm_gateway.remove_profile(&profile.id);
        return Err(err);
    }
    Ok(())
}

/// Replace a profile with the given complete profile (must carry the
/// target id). The idiomatic update form: load, modify and pass the full
/// record back.
pub async fn update(ctx: &ApiContext, profile: &LlmProfile) -> ApiResult<()> {
    if !ctx.llm_gateway.profile_registry().has(&profile.id) {
        return Err(not_found("profile", &profile.id));
    }
    validate_profile(profile)?;
    crate::infra::config::validate_llm_profile(profile)?;
    let assembled = super::llm_provider::assemble_check(ctx, profile).await;
    let previous = ctx.llm_gateway.profile_registry().get(&profile.id);
    let persisted = assembled.clone();
    ctx.llm_gateway.register_profile(assembled)?;
    let mut managed = load_api_managed(ctx).await;
    upsert_api_managed(&mut managed, persisted);
    if let Err(err) = save_api_managed(ctx, &managed).await {
        match previous {
            Some(previous) => {
                let _ = ctx.llm_gateway.register_profile(previous);
            }
            None => {
                ctx.llm_gateway.remove_profile(&profile.id);
            }
        }
        return Err(err);
    }
    Ok(())
}

/// Create a profile and announce it through the shared resource event.
pub async fn create_with_impact(
    ctx: &ApiContext,
    profile: &LlmProfile,
) -> ApiResult<crate::infra::dependency::UpdateImpactReport> {
    create(ctx, profile).await?;
    crate::infra::dependency::apply_resource_impact(
        ctx,
        crate::infra::dependency::DependencyKind::Profile,
        &profile.id,
        "profile",
        "saved",
    )
    .await
}

/// Update a profile and report the impact on dependent workflows and agent
/// templates. The update always applies; dependents that now fail formal
/// validation are reported.
pub async fn update_with_impact(
    ctx: &ApiContext,
    profile: &LlmProfile,
) -> ApiResult<crate::infra::dependency::UpdateImpactReport> {
    update(ctx, profile).await?;
    crate::infra::dependency::apply_resource_impact(
        ctx,
        crate::infra::dependency::DependencyKind::Profile,
        &profile.id,
        "profile",
        "saved",
    )
    .await
}

/// Get a profile by id; an empty id resolves to the default profile.
/// The returned clone carries freshly computed thinking support so
/// clients never need to derive it from config alone.
pub async fn get(ctx: &ApiContext, id: &str) -> ApiResult<LlmProfile> {
    let profile = ctx
        .llm_gateway
        .profile_registry()
        .get(id)
        .ok_or_else(|| not_found("profile", id))?;
    Ok(super::llm_provider::enrich_thinking_capabilities(
        ctx, &profile,
    ))
}

/// List all registered profiles, each with freshly computed thinking
/// support stamped on the returned clone.
pub async fn list(ctx: &ApiContext) -> ApiResult<Vec<LlmProfile>> {
    Ok(ctx
        .llm_gateway
        .profile_registry()
        .list()
        .iter()
        .map(|profile| super::llm_provider::enrich_thinking_capabilities(ctx, profile))
        .collect())
}

/// Delete a profile; errors with `NotFound` when it does not exist.
/// The deletion is removed from the durable API-managed list (and from
/// the persisted default when it pointed at this id) so a restart does
/// not resurrect it; a snapshot failure restores the registration.
pub async fn delete(ctx: &ApiContext, id: &str) -> ApiResult<()> {
    let removed = ctx
        .llm_gateway
        .remove_profile(id)
        .ok_or_else(|| not_found("profile", id))?;
    let mut managed = load_api_managed(ctx).await;
    managed.retain(|profile| profile.id != id);
    let persisted_default = load_api_default(ctx).await;
    let clear_default = persisted_default.as_deref() == Some(id);
    let persist = async {
        save_api_managed(ctx, &managed).await?;
        if clear_default {
            save_api_default(ctx, None).await?;
        }
        Ok::<(), ApiError>(())
    };
    if let Err(err) = persist.await {
        let _ = ctx.llm_gateway.register_profile(removed);
        if clear_default {
            if let Some(default_id) = persisted_default.as_deref() {
                let _ = ctx.llm_gateway.profile_registry().set_default(default_id);
            }
        }
        return Err(err);
    }
    Ok(())
}

/// Delete a profile and report the impact on dependents that still
/// reference the removed id.
pub async fn delete_with_impact(
    ctx: &ApiContext,
    id: &str,
) -> ApiResult<crate::infra::dependency::UpdateImpactReport> {
    delete(ctx, id).await?;
    crate::infra::dependency::apply_resource_impact(
        ctx,
        crate::infra::dependency::DependencyKind::Profile,
        id,
        "profile",
        "deleted",
    )
    .await
}

/// Filter the profile list by id/name/format/model.
pub async fn query(ctx: &ApiContext, filter: &LlmProfileFilter) -> ApiResult<Vec<LlmProfile>> {
    let profiles = list(ctx).await?;
    Ok(profiles
        .into_iter()
        .filter(|p| {
            if let Some(id) = &filter.id {
                if !p.id.contains(id.as_str()) {
                    return false;
                }
            }
            if let Some(name) = &filter.name {
                if !p.name.contains(name.as_str()) {
                    return false;
                }
            }
            if let Some(format) = &filter.format {
                if p.format != *format {
                    return false;
                }
            }
            if let Some(model) = &filter.model {
                if !p.model.contains(model.as_str()) {
                    return false;
                }
            }
            true
        })
        .collect())
}

// ── default profile ─────────────────────────────────────────────

/// Set the default profile explicitly. Until one is set, the gateway
/// has no default and empty-id resolution fails. The choice is persisted beside
/// the API-managed list; a snapshot failure rolls the in-memory default
/// back to its previous value.
pub async fn set_default(ctx: &ApiContext, id: &str) -> ApiResult<()> {
    let previous = ctx.llm_gateway.profile_registry().default_id();
    ctx.llm_gateway.profile_registry().set_default(id)?;
    if let Err(err) = save_api_default(ctx, Some(id)).await {
        match previous.as_deref() {
            Some(previous_id) => {
                let _ = ctx.llm_gateway.profile_registry().set_default(previous_id);
            }
            None => ctx.llm_gateway.profile_registry().clear_default(),
        }
        return Err(err);
    }
    Ok(())
}

/// Set the default profile and announce the transition so clients with a
/// cached default invalidate.
pub async fn set_default_with_event(ctx: &ApiContext, id: &str) -> ApiResult<()> {
    set_default(ctx, id).await?;
    crate::infra::dependency::publish_resource_changed(ctx, "profile", id, "saved").await;
    Ok(())
}

// ── durable API-managed profiles ────────────────────────────────

/// Snapshot key holding profiles created or updated through this API.
/// File-layer profiles are not copied here: on restore they are simply
/// reloaded from their files, and API-managed entries overlay them by id.
const API_MANAGED_KEY: &str = "llm:api_managed_profiles";

/// Snapshot key holding the API-chosen default profile id.
const API_DEFAULT_KEY: &str = "llm:api_default_profile";

async fn load_api_managed(ctx: &ApiContext) -> Vec<LlmProfile> {
    match ctx.persistence.load_snapshot(API_MANAGED_KEY).await {
        Ok(Some(value)) => match serde_json::from_value::<Vec<LlmProfile>>(value) {
            Ok(profiles) => profiles,
            Err(err) => {
                tracing::warn!(error = %err, "ignoring malformed API-managed profile snapshot");
                Vec::new()
            }
        },
        Ok(None) => Vec::new(),
        Err(err) => {
            tracing::warn!(error = %err, "cannot load API-managed profile snapshot");
            Vec::new()
        }
    }
}

async fn save_api_managed(ctx: &ApiContext, profiles: &[LlmProfile]) -> ApiResult<()> {
    ctx.persistence
        .save_snapshot(API_MANAGED_KEY, &serde_json::to_value(profiles)?)
        .await
}

async fn load_api_default(ctx: &ApiContext) -> Option<String> {
    ctx.persistence
        .load_snapshot(API_DEFAULT_KEY)
        .await
        .ok()
        .flatten()
        .and_then(|value| value.as_str().map(str::to_string))
        .filter(|id| !id.is_empty())
}

async fn save_api_default(ctx: &ApiContext, id: Option<&str>) -> ApiResult<()> {
    let value = match id {
        Some(id) => serde_json::Value::String(id.to_string()),
        None => serde_json::Value::Null,
    };
    ctx.persistence.save_snapshot(API_DEFAULT_KEY, &value).await
}

fn upsert_api_managed(managed: &mut Vec<LlmProfile>, profile: LlmProfile) {
    match managed.iter_mut().find(|entry| entry.id == profile.id) {
        Some(entry) => *entry = profile,
        None => managed.push(profile),
    }
}

/// Re-register API-managed profiles after the file layer at startup and
/// re-apply the persisted default when its target exists. Persisted
/// entries overlay same-id file profiles (an explicit runtime operation
/// outranks the file baseline); an entry that no longer validates is
/// skipped with a warning instead of blocking startup.
pub async fn restore_persisted(ctx: &ApiContext) -> ApiResult<()> {
    for profile in load_api_managed(ctx).await {
        let assembled = super::llm_provider::assemble_check(ctx, &profile).await;
        if let Err(err) = ctx.llm_gateway.register_profile(assembled) {
            tracing::warn!(profile_id = %profile.id, error = %err, "skipping unrestorable persisted LLM profile");
        }
    }
    if let Some(default_id) = load_api_default(ctx).await {
        if ctx.llm_gateway.profile_registry().has(&default_id) {
            ctx.llm_gateway
                .profile_registry()
                .set_default(&default_id)?;
        } else {
            tracing::warn!(profile_id = %default_id, "persisted default LLM profile no longer exists");
        }
    }
    Ok(())
}

pub async fn get_default(ctx: &ApiContext) -> ApiResult<Option<LlmProfile>> {
    Ok(ctx
        .llm_gateway
        .profile_registry()
        .get_default()
        .map(|profile| super::llm_provider::enrich_thinking_capabilities(ctx, &profile)))
}

pub async fn get_default_id(ctx: &ApiContext) -> ApiResult<Option<String>> {
    Ok(ctx.llm_gateway.profile_registry().default_id())
}

// ── export / import (key masking) ───────────────────────────────

/// Export a profile with the API key masked. The masked value
/// (`***HIDDEN***`) is rejected by [`import_json`].
pub async fn export(ctx: &ApiContext, id: &str) -> ApiResult<Value> {
    let profile = get(ctx, id).await?;
    Ok(mask_profile(&profile))
}

/// Export all profiles with API keys masked.
pub async fn export_all(ctx: &ApiContext) -> ApiResult<Vec<Value>> {
    let profiles = list(ctx).await?;
    Ok(profiles.iter().map(mask_profile).collect())
}

/// Export one profile as a pretty JSON string (masked).
pub async fn export_json(ctx: &ApiContext, id: &str) -> ApiResult<String> {
    let value = export(ctx, id).await?;
    Ok(serde_json::to_string_pretty(&value)?)
}

/// Export all profiles as a pretty JSON array (masked).
pub async fn export_all_json(ctx: &ApiContext) -> ApiResult<String> {
    let value = export_all(ctx).await?;
    Ok(serde_json::to_string_pretty(&value)?)
}

/// Import one profile from a JSON string; rejects exports whose key is
/// still masked. Returns the imported profile id.
pub async fn import_json(ctx: &ApiContext, json: &str) -> ApiResult<String> {
    let profile: LlmProfile =
        serde_json::from_str(json).map_err(|e| ApiError::Validation(e.to_string()))?;
    if profile.api_key.as_deref() == Some(MASKED_API_KEY) {
        return Err(ApiError::Validation(
            "Cannot import a profile with a masked API key; supply the real key".into(),
        ));
    }
    create(ctx, &profile).await?;
    Ok(profile.id)
}

/// Import several profiles from a JSON array string; returns the ids of
/// all successfully imported profiles.
pub async fn import_all_json(ctx: &ApiContext, json: &str) -> ApiResult<Vec<String>> {
    let profiles: Vec<LlmProfile> =
        serde_json::from_str(json).map_err(|e| ApiError::Validation(e.to_string()))?;
    let mut ids = Vec::new();
    for profile in profiles {
        if profile.api_key.as_deref() == Some(MASKED_API_KEY) {
            continue;
        }
        if create(ctx, &profile).await.is_ok() {
            ids.push(profile.id);
        }
    }
    Ok(ids)
}

/// Validate a profile without registering or persisting it.
///
/// Runs the shared `wf_llm::config::profile::validate_profile` check plus the
/// config-layer profile checks (request limits, prompt-caching TTL) so the
/// verdict always agrees with `create` / `update`. `api_key` is intentionally
/// not required — it may be injected per request (see `wf-llm`).
pub fn validate(_ctx: &ApiContext, profile: &LlmProfile) -> (bool, Vec<String>) {
    let mut errors = Vec::new();
    if let Err(err) = validate_profile(profile) {
        errors.push(err.to_string());
    }
    if let Err(err) = crate::infra::config::validate_llm_profile(profile) {
        errors.push(err.to_string());
    }
    (errors.is_empty(), errors)
}

// ── templates ───────────────────────────────────────────────────

/// Well-known persistence key holding the runtime custom profile templates.
const CUSTOM_TEMPLATES_KEY: &str = "custom:llm_profile_templates";

async fn load_custom_templates(ctx: &ApiContext) -> Vec<LlmProfileTemplate> {
    ctx.persistence
        .load_snapshot(CUSTOM_TEMPLATES_KEY)
        .await
        .ok()
        .flatten()
        .and_then(|value| serde_json::from_value::<Vec<LlmProfileTemplate>>(value).ok())
        .unwrap_or_default()
}

/// List the built-in profile templates plus any custom templates registered
/// through [`add_template`].
pub async fn list_templates(ctx: &ApiContext) -> ApiResult<Vec<LlmProfileTemplate>> {
    let mut templates = builtin_templates();
    templates.extend(load_custom_templates(ctx).await);
    Ok(templates)
}

pub async fn get_template(ctx: &ApiContext, name: &str) -> ApiResult<Option<LlmProfileTemplate>> {
    Ok(list_templates(ctx)
        .await?
        .into_iter()
        .find(|t| t.name == name))
}

/// Register a runtime custom template (persisted through the context's
/// persistence layer). The name must be unique across the built-in and
/// custom templates.
pub async fn add_template(ctx: &ApiContext, template: LlmProfileTemplate) -> ApiResult<()> {
    if template.name.trim().is_empty() {
        return Err(ApiError::Validation("template name is required".into()));
    }
    let mut custom = load_custom_templates(ctx).await;
    if builtin_templates().iter().any(|t| t.name == template.name)
        || custom.iter().any(|t| t.name == template.name)
    {
        return Err(ApiError::already_exists("template", &template.name));
    }
    custom.push(template);
    ctx.persistence
        .save_snapshot(CUSTOM_TEMPLATES_KEY, &serde_json::to_value(custom)?)
        .await?;
    Ok(())
}

/// Remove a runtime custom template by name. Built-in templates cannot be
/// removed. Returns whether a template was removed.
pub async fn remove_template(ctx: &ApiContext, name: &str) -> ApiResult<bool> {
    let mut custom = load_custom_templates(ctx).await;
    let before = custom.len();
    custom.retain(|t| t.name != name);
    if custom.len() == before {
        return Ok(false);
    }
    ctx.persistence
        .save_snapshot(CUSTOM_TEMPLATES_KEY, &serde_json::to_value(custom)?)
        .await?;
    Ok(true)
}

/// Create a profile from a template: start from the template profile and
/// overlay the caller's overrides (JSON object of `LlmProfile` fields;
/// `id`/`name` fall back to a generated id / the template name).
pub async fn create_from_template(
    ctx: &ApiContext,
    template_name: &str,
    overrides: &Value,
) -> ApiResult<String> {
    let template = get_template(ctx, template_name)
        .await?
        .ok_or_else(|| not_found("template", template_name))?;

    let mut base = serde_json::to_value(&template.profile)?;
    if let Value::Object(map) = &mut base {
        if let Some(overrides) = overrides.as_object() {
            for (key, value) in overrides {
                map.insert(key.clone(), value.clone());
            }
        }
    }

    let generated_id = format!("profile-{}", wf_common::now());
    let name = overrides
        .get("name")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| template.name.clone());
    let base_map = base.as_object_mut().expect("profile serializes to object");
    if base_map
        .get("id")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        base_map.insert("id".to_string(), json!(generated_id));
    }
    if base_map
        .get("name")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        base_map.insert("name".to_string(), json!(name));
    }

    let profile: LlmProfile =
        serde_json::from_value(base).map_err(|e| ApiError::Validation(e.to_string()))?;
    create(ctx, &profile).await?;
    Ok(profile.id)
}

/// Mask the api key of a serialized profile.
fn mask_profile(profile: &LlmProfile) -> Value {
    let mut value = serde_json::to_value(profile).unwrap_or_else(|_| json!({}));
    if let Some(map) = value.as_object_mut() {
        if map.contains_key("api_key") {
            map.insert("api_key".into(), json!(MASKED_API_KEY));
        }
    }
    value
}

fn template_profile(
    format: LlmFormat,
    model: &str,
    generation: wf_types::llm::generation::LlmGenerationParams,
) -> LlmProfile {
    LlmProfile {
        id: String::new(),
        name: String::new(),
        format,
        provider_id: None,
        model: model.to_string(),
        supported_thinking_levels: Vec::new(),
        api_key: None,
        base_url: None,
        request_limits: None,
        generation: Some(generation),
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

fn builtin_templates() -> Vec<LlmProfileTemplate> {
    use wf_types::llm::generation::LlmGenerationParams;
    vec![
        LlmProfileTemplate {
            name: "openai-chat".into(),
            description: "OpenAI Chat API configuration template".into(),
            profile: template_profile(
                LlmFormat::OpenaiChat,
                "gpt-5",
                LlmGenerationParams {
                    temperature: Some(0.7),
                    max_tokens: Some(8192),
                    // OpenAI reasoning models reject `max_tokens`; the
                    // template states this explicitly rather than inferring
                    // it from the model name.
                    max_token_field: Some(LlmMaxTokenField::MaxCompletionTokens),
                    ..Default::default()
                },
            ),
        },
        LlmProfileTemplate {
            name: "anthropic".into(),
            description: "Anthropic Claude configuration template".into(),
            profile: {
                let mut profile = template_profile(
                    LlmFormat::Anthropic,
                    "claude-4.5-opus",
                    LlmGenerationParams {
                        temperature: Some(0.7),
                        max_tokens: Some(8192),
                        ..Default::default()
                    },
                );
                // Anthropic charges a write premium but discounts later reads;
                // enable the default 5-minute tier so a new profile keeps the
                // stable system/tools/history prefix warm across agent turns.
                profile.prompt_caching = Some(LlmPromptCaching { ttl: None });
                profile
            },
        },
        LlmProfileTemplate {
            name: "gemini".into(),
            description: "Google Gemini configuration template".into(),
            profile: template_profile(
                LlmFormat::GeminiNative,
                "gemini-2.5-pro",
                LlmGenerationParams {
                    temperature: Some(0.7),
                    max_tokens: Some(8192),
                    ..Default::default()
                },
            ),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wf_resource::registry::ResourceRegistries;
    use wf_storage::context::StorageContext;

    fn make_ctx() -> Arc<ApiContext> {
        Arc::new(ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        ))
    }

    fn make_ctx_with_persistence(
        persistence: Arc<dyn crate::infra::persistence::PersistenceLayer>,
    ) -> Arc<ApiContext> {
        let mut ctx = ApiContext::new(
            StorageContext::new_memory(),
            Arc::new(ResourceRegistries::new()),
        );
        ctx.persistence = persistence;
        Arc::new(ctx)
    }

    fn profile(id: &str, format: LlmFormat, model: &str, key: Option<&str>) -> LlmProfile {
        LlmProfile {
            id: id.into(),
            name: format!("profile {}", id),
            format,
            model: model.into(),
            api_key: key.map(ToOwned::to_owned),
            ..template_profile(
                LlmFormat::OpenaiChat,
                "x",
                wf_types::llm::generation::LlmGenerationParams::default(),
            )
        }
    }

    #[tokio::test]
    async fn profile_crud_and_default() {
        let ctx = make_ctx();

        create(
            &ctx,
            &profile("p1", LlmFormat::OpenaiChat, "gpt-4o", Some("sk-1")),
        )
        .await
        .unwrap();
        create(
            &ctx,
            &profile("p2", LlmFormat::Anthropic, "claude-4", Some("sk-2")),
        )
        .await
        .unwrap();

        // Registration alone never implies a default.
        assert_eq!(get_default_id(&ctx).await.unwrap(), None);

        // Duplicate id is rejected.
        let err = create(&ctx, &profile("p1", LlmFormat::OpenaiChat, "gpt-5", None))
            .await
            .unwrap_err();
        assert!(matches!(err, ApiError::AlreadyExists { .. }));

        // Update via the full-profile form.
        let mut updated = profile("p2", LlmFormat::Anthropic, "claude-5", Some("sk-3"));
        updated.max_retries = Some(3);
        update(&ctx, &updated).await.unwrap();
        assert_eq!(get(&ctx, "p2").await.unwrap().max_retries, Some(3));

        set_default(&ctx, "p2").await.unwrap();
        assert_eq!(get_default_id(&ctx).await.unwrap().as_deref(), Some("p2"));

        delete(&ctx, "p2").await.unwrap();
        // Removing the default clears it; no silent retargeting.
        assert_eq!(get_default_id(&ctx).await.unwrap(), None);

        let err = delete(&ctx, "p2").await.unwrap_err();
        assert!(matches!(err, ApiError::NotFound { .. }));
    }

    #[tokio::test]
    async fn api_managed_profiles_and_default_survive_rebuild() {
        let persistence: Arc<dyn crate::infra::persistence::PersistenceLayer> =
            Arc::new(crate::infra::persistence::StorePersistenceLayer::memory());
        let first = make_ctx_with_persistence(persistence.clone());
        create(
            &first,
            &profile("p-api", LlmFormat::OpenaiChat, "gpt-4o", Some("sk-1")),
        )
        .await
        .unwrap();
        set_default(&first, "p-api").await.unwrap();

        // Rebuild: a file-layer profile registers first (implicit default),
        // then the persisted snapshot overlays and restores the default.
        let second = make_ctx_with_persistence(persistence.clone());
        second
            .llm_gateway
            .register_profile(profile("p-file", LlmFormat::OpenaiChat, "gpt-4o", None).clone())
            .unwrap();
        restore_persisted(&second).await.unwrap();
        assert!(second.llm_gateway.profile_registry().has("p-api"));
        assert_eq!(
            get_default_id(&second).await.unwrap().as_deref(),
            Some("p-api")
        );

        // Deletion is durable too: after a delete, a rebuild keeps the
        // profile gone and the persisted default cleared.
        delete(&second, "p-api").await.unwrap();
        let third = make_ctx_with_persistence(persistence);
        third
            .llm_gateway
            .register_profile(profile("p-file", LlmFormat::OpenaiChat, "gpt-4o", None).clone())
            .unwrap();
        restore_persisted(&third).await.unwrap();
        assert!(!third.llm_gateway.profile_registry().has("p-api"));
        // The persisted default was cleared with the deletion and direct
        // registration implies no default, so none is in effect.
        assert_eq!(get_default_id(&third).await.unwrap(), None);
    }

    #[tokio::test]
    async fn export_masks_api_key_and_import_rejects_it() {
        let ctx = make_ctx();

        create(
            &ctx,
            &profile("p-exp", LlmFormat::OpenaiChat, "gpt-4o", Some("sk-secret")),
        )
        .await
        .unwrap();

        let exported = export(&ctx, "p-exp").await.unwrap();
        assert_eq!(exported["api_key"], json!(MASKED_API_KEY));

        let json = export_json(&ctx, "p-exp").await.unwrap();
        assert!(json.contains(MASKED_API_KEY));
        assert!(!json.contains("sk-secret"));

        // Re-importing a masked export must fail.
        let err = import_json(&ctx, &json).await.unwrap_err();
        assert!(matches!(err, ApiError::Validation(_)));

        // A clean import round-trips.
        let clean = serde_json::json!({
            "id": "p-imp",
            "name": "imported",
            "format": "OPENAI_CHAT",
            "model": "gpt-4o",
            "api_key": "sk-imported",
        });
        let id = import_json(&ctx, &clean.to_string()).await.unwrap();
        assert_eq!(id, "p-imp");
        assert_eq!(
            get(&ctx, "p-imp").await.unwrap().api_key.as_deref(),
            Some("sk-imported")
        );
    }

    #[tokio::test]
    async fn templates_and_filter() {
        let ctx = make_ctx();

        let templates = list_templates(&ctx).await.unwrap();
        assert_eq!(templates.len(), 3);
        let anthropic = templates
            .iter()
            .find(|template| template.name == "anthropic")
            .expect("anthropic template is built in");
        assert!(anthropic.profile.prompt_caching.is_some());

        let id = create_from_template(
            &ctx,
            "openai-chat",
            &json!({ "id": "tpl-1", "api_key": "sk-tpl" }),
        )
        .await
        .unwrap();
        assert_eq!(id, "tpl-1");
        let created = get(&ctx, "tpl-1").await.unwrap();
        assert_eq!(created.model, "gpt-5");
        assert_eq!(created.format, LlmFormat::OpenaiChat);

        // Generated id when none is supplied.
        let auto = create_from_template(&ctx, "gemini", &json!({ "api_key": "sk-g" }))
            .await
            .unwrap();
        assert!(auto.starts_with("profile-"));

        let matched = query(
            &ctx,
            &LlmProfileFilter {
                format: Some(LlmFormat::GeminiNative),
                ..LlmProfileFilter::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].id, auto);
    }

    #[tokio::test]
    async fn custom_templates_add_remove() {
        let ctx = make_ctx();

        // Custom template registration is persisted per-context.
        let custom = LlmProfileTemplate {
            name: "custom-chat".into(),
            description: "A runtime template".into(),
            profile: template_profile(
                LlmFormat::OpenaiChat,
                "gpt-custom",
                wf_types::llm::generation::LlmGenerationParams::default(),
            ),
        };
        add_template(&ctx, custom.clone()).await.unwrap();
        let err = add_template(&ctx, custom.clone()).await.unwrap_err();
        assert!(matches!(err, ApiError::AlreadyExists { .. }));
        let err = add_template(
            &ctx,
            LlmProfileTemplate {
                name: "openai-chat".into(),
                description: "clashes with builtin".into(),
                profile: template_profile(
                    LlmFormat::OpenaiChat,
                    "x",
                    wf_types::llm::generation::LlmGenerationParams::default(),
                ),
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ApiError::AlreadyExists { .. }));

        let templates = list_templates(&ctx).await.unwrap();
        assert_eq!(templates.len(), 4);
        assert!(get_template(&ctx, "custom-chat").await.unwrap().is_some());

        let id = create_from_template(&ctx, "custom-chat", &json!({ "api_key": "sk-c" }))
            .await
            .unwrap();
        assert!(id.starts_with("profile-"));

        assert!(remove_template(&ctx, "custom-chat").await.unwrap());
        assert!(!remove_template(&ctx, "custom-chat").await.unwrap());
        assert_eq!(list_templates(&ctx).await.unwrap().len(), 3);
    }
}
