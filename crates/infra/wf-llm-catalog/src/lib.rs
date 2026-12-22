//! Built-in LLM catalog.
//!
//! This crate is the single home for what the runtime needs before any
//! file-layer or plugin configuration is loaded:
//!
//! 1. **Provider connection templates** (`providers` module): base URL,
//!    wire format, auth type, discovery mode and narrow compat defaults
//!    for the well-known providers.
//! 2. **Provider namespace mapping**: local provider ids to LiteLLM
//!    namespaces, used as the trim set and lookup scope of the runtime
//!    catalog.
//! 3. **Runtime LiteLLM catalog service** (`catalog` module): fetches the
//!    upstream table at runtime, trims it to the served namespaces, and
//!    serves metadata, pricing, and model-list projections from an
//!    immutable in-memory snapshot. No table is baked into the binary.
//!
//! `wf-llm` re-exports the provider templates and the catalog service, so
//! hosts keep one import for "what is built in".

pub mod catalog;
pub mod providers;

pub use catalog::{
    CatalogConfig, CatalogFetchOutcome, CatalogFetchRequest, CatalogFetcher, CatalogRefreshOutcome,
    CatalogStatus, HttpCatalogFetcher, LiteLlmCatalogService, DEFAULT_LITELLM_CATALOG_URL,
};

use std::collections::HashMap;

/// Extract a custom `litellm_provider` declaration from a provider definition.
///
/// Returns the declared upstream namespace, if any. No validation is done
/// here: unknown namespaces simply miss the qualified lookup and fall back
/// to the canonical entry downstream.
pub fn custom_litellm_of(definition: &llm_types::llm::LlmProviderDefinition) -> Option<&str> {
    definition
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.get("litellm_provider"))
        .and_then(|value| value.as_str())
}

/// Resolve the effective LiteLLM namespace for a local provider id.
///
/// An explicit custom declaration always wins over the built-in mapping,
/// matching the file-layer-wins registration order.
pub fn resolve_litellm_namespace<'a>(
    provider_id: &str,
    custom: Option<&'a str>,
) -> Option<&'a str> {
    custom.or_else(|| litellm_provider_for(provider_id))
}

/// Assemble the local-id to LiteLLM-namespace mapping for pricing and
/// metadata lookups.
///
/// Built-in templates already carry their upstream namespace declaration,
/// so both built-in and file-layer entries are read through the same
/// `litellm_provider` declaration path. A file-layer record without a
/// declaration keeps the built-in mapping, since such overrides normally
/// only adjust connection fields while staying with the same vendor.
pub fn provider_mapping_for(
    definitions: &[llm_types::llm::LlmProviderDefinition],
) -> HashMap<String, String> {
    let mut mapping = HashMap::new();
    for definition in providers::builtin_provider_definitions() {
        if let Some(namespace) = custom_litellm_of(&definition) {
            mapping.insert(definition.id.clone(), namespace.to_string());
        }
    }
    for definition in definitions {
        if let Some(namespace) = custom_litellm_of(definition) {
            mapping.insert(definition.id.clone(), namespace.to_string());
        }
    }
    mapping
}

/// Trim namespace set for a complete provider definition list: built-in
/// templates seeded by [`provider_mapping_for`] plus every explicit
/// `litellm_provider` declaration in `definitions`.
pub fn trim_namespaces_for(
    definitions: &[llm_types::llm::LlmProviderDefinition],
) -> std::collections::HashSet<String> {
    provider_mapping_for(definitions).into_values().collect()
}

/// Map a local provider id to the LiteLLM provider namespace used by the
/// runtime catalog, when known.
///
/// Built-in ids map to their upstream LiteLLM provider name. Custom
/// providers should expose the same value through their definition metadata
/// under the `litellm_provider` key; callers can resolve that separately.
pub fn litellm_provider_for(provider_id: &str) -> Option<&'static str> {
    match provider_id {
        "builtin-openai" | "builtin-openai-responses" | "builtin-openai-codex" => Some("openai"),
        "builtin-anthropic" => Some("anthropic"),
        "builtin-gemini" => Some("gemini"),
        // Vertex serves its own model family under `vertex_ai/*`; sharing
        // the Gemini namespace would miss vertex-only models.
        "builtin-google-vertex" => Some("vertex_ai"),
        "builtin-ollama" => Some("ollama"),
        // The upstream table tracks no openrouter-specific entries today;
        // kept so a future table with `openrouter/*` keys resolves
        // without a code change. Canonical fallback covers current models.
        "builtin-openrouter" => Some("openrouter"),
        "builtin-deepseek" => Some("deepseek"),
        "builtin-groq" => Some("groq"),
        "builtin-together" => Some("together_ai"),
        "builtin-fireworks" => Some("fireworks_ai"),
        "builtin-cerebras" => Some("cerebras"),
        "builtin-baseten" => Some("baseten"),
        "builtin-nvidia" => Some("nvidia_nim"),
        "builtin-moonshotai" | "builtin-moonshotai-cn" | "builtin-kimi-coding" => Some("moonshot"),
        "builtin-zai" | "builtin-zai-coding-cn" => Some("zai"),
        "builtin-xiaomi"
        | "builtin-xiaomi-token-plan-ams"
        | "builtin-xiaomi-token-plan-cn"
        | "builtin-xiaomi-token-plan-sgp" => Some("xiaomi_mimo"),
        "builtin-qwen-token-plan"
        | "builtin-qwen-token-plan-cn"
        | "builtin-qwen-token-plan-individual" => Some("dashscope"),
        "builtin-github-copilot" => Some("github_copilot"),
        "builtin-mistral" => Some("mistral"),
        "builtin-opencode" | "builtin-opencode-go" => Some("openai"),
        "builtin-azure" => Some("azure"),
        "builtin-cloudflare-ai-gateway" | "builtin-cloudflare-workers-ai" => Some("cloudflare"),
        "builtin-minimax" | "builtin-minimax-cn" => Some("minimax"),
        "builtin-vercel-ai-gateway" => Some("vercel_ai_gateway"),
        "builtin-meta" => Some("meta"),
        "builtin-xai" => Some("xai"),
        // Bedrock entries in the upstream table use unprefixed model ids,
        // so this mapping currently misses and the canonical fallback
        // covers them. Kept for forward compatibility with qualified keys.
        "builtin-amazon-bedrock" => Some("bedrock_converse"),
        "builtin-ant-ling" => None,
        "builtin-huggingface" => None,
        _ => None,
    }
}

pub use providers::{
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertex_maps_to_vertex_namespace() {
        assert_eq!(litellm_provider_for("builtin-gemini"), Some("gemini"));
        assert_eq!(
            litellm_provider_for("builtin-google-vertex"),
            Some("vertex_ai")
        );
        assert_eq!(litellm_provider_for("builtin-huggingface"), None);
    }

    fn test_definition(
        id: &str,
        litellm_provider: Option<&str>,
    ) -> llm_types::llm::LlmProviderDefinition {
        llm_types::llm::LlmProviderDefinition {
            id: id.to_string(),
            name: None,
            description: None,
            base_url: None,
            default_headers: None,
            format: llm_types::llm::LlmFormat::OpenaiChat,
            model_discovery: None,
            api_version: None,
            metadata: litellm_provider.map(|namespace| {
                [("litellm_provider".to_string(), serde_json::json!(namespace))]
                    .into_iter()
                    .collect()
            }),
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

    #[test]
    fn mapping_assembly_prefers_custom_declarations() {
        let definitions = vec![
            test_definition("my-mistral-proxy", Some("mistral")),
            test_definition("builtin-azure", Some("custom_azure")),
            test_definition("plain-proxy", None),
        ];
        let mapping = provider_mapping_for(&definitions);
        // Custom-only id gains a namespace.
        assert_eq!(
            mapping.get("my-mistral-proxy").map(String::as_str),
            Some("mistral")
        );
        // Explicit declaration wins over the built-in mapping.
        assert_eq!(
            mapping.get("builtin-azure").map(String::as_str),
            Some("custom_azure")
        );
        // No declaration leaves the id unmapped.
        assert!(!mapping.contains_key("plain-proxy"));
        // Untouched built-ins keep their mapping.
        assert_eq!(
            mapping.get("builtin-mistral").map(String::as_str),
            Some("mistral")
        );
    }

    #[test]
    fn builtin_definitions_carry_namespace_declaration() {
        let definitions = builtin_provider_definitions();
        let mistral = definitions
            .iter()
            .find(|d| d.id == "builtin-mistral")
            .expect("mistral template");
        assert_eq!(custom_litellm_of(mistral), Some("mistral"));
        let mapping = provider_mapping_for(&[]);
        assert_eq!(
            mapping.get("builtin-mistral").map(String::as_str),
            Some("mistral")
        );
    }
}
