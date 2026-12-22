//! Token pricing resolution for LLM cost accounting.
//!
//! Two price sources, consulted in a fixed order: user-managed
//! `pricing_rule` entries from storage always win, and the runtime
//! LiteLLM catalog snapshot is the fallback. The catalog service lives in
//! `wf-llm-catalog` and implements the same resolver trait, so refreshing
//! the snapshot changes prices for new usage without rebuilding the
//! resolver. The resolver trait itself lives in `llm-suite-token` (so the
//! gateway in the submodule can depend on it without knowing about this
//! host crate); this crate supplies the concrete storage resolver, the
//! provider-mapping wrapper, and the runtime factory.

pub mod mapped;
pub mod resolver;
pub mod storage_table;

pub use mapped::ProviderMappedPricingResolver;
pub use resolver::{ModelKey, PricingResolver};
pub use storage_table::StoragePricingResolver;

use std::collections::HashMap;
use std::sync::Arc;

use wf_storage::context::StorageContext;

/// Build the mapped resolver used at runtime.
///
/// The storage-backed custom table and the catalog fallback stay separate
/// inside a [`ProviderMappedPricingResolver`] so every custom rule wins
/// over every catalog entry. `mapping` translates local provider ids to
/// LiteLLM namespaces for provider-specific pricing. `catalog` is the
/// runtime catalog service as a pricing resolver; pass an empty snapshot
/// service when no catalog is wired.
pub async fn build_mapped_resolver(
    storage: Option<&StorageContext>,
    catalog: Arc<dyn llm_token::PricingResolver>,
    mapping: HashMap<String, String>,
) -> Arc<dyn llm_token::PricingResolver> {
    let custom: Arc<dyn llm_token::PricingResolver> = match storage {
        Some(ctx) => Arc::new(StoragePricingResolver::from_context(ctx).await),
        None => Arc::new(StoragePricingResolver::empty()),
    };
    Arc::new(ProviderMappedPricingResolver::new(custom, catalog, mapping))
}
