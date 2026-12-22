//! Pricing resolver translating local provider ids to LiteLLM namespaces.
//!
//! The runtime catalog stores provider-specific variants under keys such
//! as `azure/gpt-4o`, while local provider ids (`builtin-azure`) are not
//! valid LiteLLM namespaces. This wrapper maps local ids first and tries
//! the provider-qualified model key before falling back to the canonical
//! model-only entry. Storage-backed custom rules always win over the
//! catalog, so explicit configuration stays authoritative.

use std::collections::HashMap;
use std::sync::Arc;

use crate::resolver::PricingResolver;
use llm_token::ResolvedPricing;

/// Maps `(provider, model)` to pricing with LiteLLM namespace translation.
///
/// Holds the custom and catalog resolvers separately so every custom
/// rule — local, qualified or canonical — is consulted before any catalog
/// entry.
pub struct ProviderMappedPricingResolver {
    custom: Arc<dyn PricingResolver>,
    catalog: Arc<dyn PricingResolver>,
    mapping: HashMap<String, String>,
}

impl ProviderMappedPricingResolver {
    /// `mapping` translates local provider ids to LiteLLM namespaces.
    /// Providers absent from it resolve through the canonical fallback.
    pub fn new(
        custom: Arc<dyn PricingResolver>,
        catalog: Arc<dyn PricingResolver>,
        mapping: HashMap<String, String>,
    ) -> Self {
        Self {
            custom,
            catalog,
            mapping,
        }
    }

    /// The active local-id to LiteLLM-namespace translation table.
    pub fn mapping(&self) -> &HashMap<String, String> {
        &self.mapping
    }
}

impl PricingResolver for ProviderMappedPricingResolver {
    fn resolve(&self, provider: Option<&str>, model: &str) -> Option<ResolvedPricing> {
        let qualified = provider
            .and_then(|id| self.mapping.get(id))
            .filter(|_| !model.contains('/'))
            .map(|namespace| format!("{namespace}/{model}"));

        // Custom rules first: a qualified custom rule, then the local and
        // canonical custom rules. Each `resolve` on the qualified key is
        // exact (the table keys it verbatim), so no catalog entry can win
        // over an explicit custom rule here.
        if let Some(key) = qualified.as_deref() {
            if let Some(resolved) = self.custom.resolve(None, key) {
                return Some(resolved);
            }
        }
        if let Some(resolved) = self.custom.resolve(provider, model) {
            return Some(resolved);
        }

        // Catalog fallback: provider-specific qualified entry, then an
        // already-qualified model name as-is, then the canonical entry
        // (the catalog resolver itself falls back from namespace to
        // model-only, so the canonical case is covered twice over).
        if let Some(key) = qualified.as_deref() {
            if let Some(resolved) = self.catalog.resolve(None, key) {
                return Some(resolved);
            }
        }
        if model.contains('/') {
            if let Some(resolved) = self.catalog.resolve(None, model) {
                return Some(resolved);
            }
        }
        self.catalog.resolve(provider, model)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage_table::StoragePricingResolver;

    fn pricing(input_per_mtok: f64) -> ResolvedPricing {
        ResolvedPricing {
            pricing: llm_token::TokenPricing {
                input_per_mtok,
                output_per_mtok: 0.0,
                cache_read_per_mtok: None,
                cache_write_5m_per_mtok: None,
                cache_write_1h_per_mtok: None,
                audio_input_per_second: None,
                audio_output_per_million_chars: None,
                tiers: None,
            },
            scope: llm_token::CacheTokenScope::IncludedInPrompt,
        }
    }

    /// Fixed-entry resolver over `(provider, model)` entries with the
    /// shared fallback: exact provider match first, then the
    /// provider-less entry — the same rule the storage and catalog
    /// resolvers implement.
    struct FixedResolver {
        entries: Vec<(Option<String>, String, f64)>,
    }

    impl PricingResolver for FixedResolver {
        fn resolve(&self, provider: Option<&str>, model: &str) -> Option<ResolvedPricing> {
            self.entries
                .iter()
                .find(|(entry_provider, entry_model, _)| {
                    entry_provider.as_deref() == provider && entry_model == model
                })
                .or_else(|| {
                    self.entries
                        .iter()
                        .find(|(entry_provider, entry_model, _)| {
                            entry_provider.is_none() && entry_model == model
                        })
                })
                .map(|(_, _, rate)| pricing(*rate))
        }
    }

    fn mapped(
        custom: Arc<dyn PricingResolver>,
        catalog: Arc<dyn PricingResolver>,
    ) -> ProviderMappedPricingResolver {
        let mapping = HashMap::from([("builtin-azure".to_string(), "azure".to_string())]);
        ProviderMappedPricingResolver::new(custom, catalog, mapping)
    }

    fn catalog() -> FixedResolver {
        FixedResolver {
            entries: vec![
                (Some("azure".to_string()), "gpt-4o".to_string(), 7.0),
                (None, "gpt-4o".to_string(), 5.0),
                (None, "azure/gpt-4o".to_string(), 7.0),
            ],
        }
    }

    #[test]
    fn custom_rule_beats_catalog_qualified_entry() {
        let custom: Arc<dyn PricingResolver> = Arc::new(FixedResolver {
            entries: vec![(
                Some("builtin-azure".to_string()),
                "gpt-4o".to_string(),
                999.0,
            )],
        });
        let catalog: Arc<dyn PricingResolver> = Arc::new(catalog());
        let resolver = mapped(custom, catalog);
        let resolved = resolver
            .resolve(Some("builtin-azure"), "gpt-4o")
            .expect("custom price");
        assert_eq!(resolved.pricing.input_per_mtok, 999.0);
    }

    #[test]
    fn qualified_catalog_entry_preferred_over_canonical() {
        let custom: Arc<dyn PricingResolver> = Arc::new(StoragePricingResolver::empty());
        let resolver = mapped(custom, Arc::new(catalog()));
        let via_mapping = resolver
            .resolve(Some("builtin-azure"), "gpt-4o")
            .expect("azure price");
        assert_eq!(via_mapping.pricing.input_per_mtok, 7.0);
        // The qualified key itself resolves directly.
        assert!(resolver.resolve(None, "azure/gpt-4o").is_some());
    }

    #[test]
    fn unmapped_provider_falls_back_to_canonical() {
        let custom: Arc<dyn PricingResolver> = Arc::new(StoragePricingResolver::empty());
        let resolver = mapped(custom, Arc::new(catalog()));
        let resolved = resolver
            .resolve(Some("builtin-unknown"), "gpt-4o")
            .expect("canonical fallback");
        assert_eq!(resolved.pricing.input_per_mtok, 5.0);
        assert!(resolver.resolve(None, "no-such-model-xyz").is_none());
    }
}
