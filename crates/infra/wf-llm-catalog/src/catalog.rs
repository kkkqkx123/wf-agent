//! Runtime LiteLLM catalog service.
//!
//! The upstream LiteLLM table is fetched at runtime, trimmed to the
//! namespaces of the providers this host actually serves, and held in an
//! immutable in-memory snapshot. Neither the full table nor the trimmed
//! projection is committed to the repository, baked into the binary, or
//! written to disk. One snapshot serves three read projections: model
//! metadata, token pricing, and per-provider model lists used as the
//! discovery fallback. Query paths read only the current snapshot and
//! never touch the network; refreshing replaces the snapshot atomically
//! and keeps the previous one on any failure.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use llm_token::{PricingResolver, ResolvedPricing};
use llm_types::llm::generation::ThinkingLevel;
use llm_types::llm::{InputModality, LlmFormat, ModelInfo, ModelMetadata, ModelType};

/// Default upstream source of the LiteLLM model table.
pub const DEFAULT_LITELLM_CATALOG_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";

/// Default bound on one catalog download, in bytes.
const DEFAULT_MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// Runtime catalog configuration: where the table comes from and how a
/// single fetch is bounded. The source URL is deployment configuration,
/// never request input, so refresh endpoints cannot be aimed at arbitrary
/// addresses.
#[derive(Debug, Clone)]
pub struct CatalogConfig {
    /// Upstream LiteLLM JSON URL (or a mirror of it).
    pub source_url: String,
    /// Bound on the whole fetch, connection included.
    pub timeout: Duration,
    /// Maximum accepted response body size in bytes.
    pub max_response_bytes: usize,
    /// Optional proxy route for the fetch, in the shared proxy URL form.
    pub proxy: Option<String>,
}

impl Default for CatalogConfig {
    fn default() -> Self {
        Self {
            source_url: DEFAULT_LITELLM_CATALOG_URL.to_string(),
            timeout: Duration::from_secs(30),
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            proxy: None,
        }
    }
}

/// One conditional fetch against the catalog source.
#[derive(Debug, Clone)]
pub struct CatalogFetchRequest {
    pub url: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub timeout: Duration,
    pub max_response_bytes: usize,
    pub proxy: Option<String>,
}

/// Result of one catalog fetch. `NotModified` answers a conditional
/// request whose validators still match the held snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogFetchOutcome {
    NotModified,
    Body {
        text: String,
        etag: Option<String>,
        last_modified: Option<String>,
    },
}

/// Download transport for the catalog source. Hosts inject their own
/// implementation to reuse proxy and timeout semantics or to serve test
/// fixtures; the default implementation uses the shared rustls HTTP stack.
#[async_trait::async_trait]
pub trait CatalogFetcher: Send + Sync {
    async fn fetch(&self, request: &CatalogFetchRequest) -> Result<CatalogFetchOutcome, String>;
}

/// Default fetcher: one bounded HTTPS GET with conditional-request
/// validators. No response body larger than the configured cap is ever
/// materialized.
#[derive(Debug, Default, Clone, Copy)]
pub struct HttpCatalogFetcher;

#[async_trait::async_trait]
impl CatalogFetcher for HttpCatalogFetcher {
    async fn fetch(&self, request: &CatalogFetchRequest) -> Result<CatalogFetchOutcome, String> {
        let mut builder = reqwest::Client::builder()
            .timeout(request.timeout)
            .redirect(reqwest::redirect::Policy::limited(5));
        if let Some(proxy) = request.proxy.as_deref() {
            let proxy = reqwest::Proxy::all(proxy)
                .map_err(|error| format!("invalid catalog proxy: {error}"))?;
            builder = builder.proxy(proxy);
        }
        let client = builder
            .build()
            .map_err(|error| format!("catalog HTTP client failed: {error}"))?;
        let mut http_request = client.get(&request.url);
        if let Some(etag) = request.etag.as_deref() {
            http_request = http_request.header(reqwest::header::IF_NONE_MATCH, etag);
        }
        if let Some(last_modified) = request.last_modified.as_deref() {
            http_request = http_request.header(reqwest::header::IF_MODIFIED_SINCE, last_modified);
        }
        let mut response = http_request
            .send()
            .await
            .map_err(|error| format!("catalog fetch failed: {error}"))?;
        if response.status() == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(CatalogFetchOutcome::NotModified);
        }
        if !response.status().is_success() {
            return Err(format!(
                "catalog source returned status {}",
                response.status()
            ));
        }
        if let Some(length) = response.content_length() {
            if length as usize > request.max_response_bytes {
                return Err(format!(
                    "catalog response of {length} bytes exceeds the {} byte limit",
                    request.max_response_bytes
                ));
            }
        }
        let etag = response
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let last_modified = response
            .headers()
            .get(reqwest::header::LAST_MODIFIED)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        // Read in chunks so an oversized body aborts as soon as it crosses
        // the cap instead of being buffered in full first.
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| format!("catalog body read failed: {error}"))?
        {
            if bytes.len().saturating_add(chunk.len()) > request.max_response_bytes {
                return Err(format!(
                    "catalog response exceeds the {} byte limit",
                    request.max_response_bytes
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        let text = String::from_utf8(bytes)
            .map_err(|error| format!("catalog response is not UTF-8: {error}"))?;
        Ok(CatalogFetchOutcome::Body {
            text,
            etag,
            last_modified,
        })
    }
}

/// Observable state of the held snapshot plus the last refresh attempt.
/// Responses expose statistics only, never table contents.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct CatalogStatus {
    /// Whether a snapshot with retained entries is currently held.
    pub available: bool,
    pub source_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    /// Entries in the last fetched upstream table.
    pub upstream_count: usize,
    /// Entries retained after trimming to the served namespaces.
    pub retained_count: usize,
    /// Retained entries per LiteLLM namespace.
    pub provider_counts: BTreeMap<String, usize>,
    /// Whether a refresh is currently running.
    pub refreshing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refresh_duration_ms: Option<u64>,
}

/// Summary of one successful refresh. `Unchanged` means the source
/// answered the conditional request with `304` and the held snapshot
/// kept serving.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CatalogRefreshOutcome {
    Updated {
        upstream_count: usize,
        retained_count: usize,
        provider_counts: BTreeMap<String, usize>,
        duration_ms: u64,
    },
    Unchanged {
        retained_count: usize,
        duration_ms: u64,
    },
}

/// Immutable trimmed projection of one fetched table. Replaced as a
/// whole on every successful refresh; readers take the current `Arc`.
#[derive(Debug, Clone, Default)]
struct CatalogSnapshot {
    metadata: HashMap<String, ModelMetadata>,
    pricing: HashMap<String, ResolvedPricing>,
    models_by_namespace: HashMap<String, Vec<ModelInfo>>,
    source_url: String,
    fetched_at_ms: Option<i64>,
    etag: Option<String>,
    last_modified: Option<String>,
    upstream_count: usize,
    provider_counts: BTreeMap<String, usize>,
}

#[derive(Debug, Default)]
struct RefreshState {
    refreshing: bool,
    last_error: Option<String>,
    last_refresh_duration_ms: Option<u64>,
}

struct CatalogInner {
    config: CatalogConfig,
    fetcher: Arc<dyn CatalogFetcher>,
    snapshot: RwLock<Arc<CatalogSnapshot>>,
    /// Serializes refreshes: concurrent callers queue behind the running
    /// refresh and then answer from the fresh validators instead of
    /// downloading again.
    refresh_lock: tokio::sync::Mutex<()>,
    refresh_state: Mutex<RefreshState>,
    /// Trim namespaces last used (or explicitly announced). Background
    /// refreshes reuse this set; explicit refreshes replace it with the
    /// live provider namespace set.
    trim_namespaces: RwLock<HashSet<String>>,
}

/// Shared handle to the runtime catalog. Clones address the same
/// snapshot, so every consumer (pricing, metadata queries, model lists)
/// observes refreshes immediately.
#[derive(Clone)]
pub struct LiteLlmCatalogService {
    inner: Arc<CatalogInner>,
}

impl LiteLlmCatalogService {
    /// Service fetching through the default HTTP transport.
    pub fn new(config: CatalogConfig) -> Self {
        Self::with_fetcher(config, Arc::new(HttpCatalogFetcher))
    }

    /// Service with an injected fetch transport.
    pub fn with_fetcher(config: CatalogConfig, fetcher: Arc<dyn CatalogFetcher>) -> Self {
        let source_url = config.source_url.clone();
        Self {
            inner: Arc::new(CatalogInner {
                config,
                fetcher,
                snapshot: RwLock::new(Arc::new(CatalogSnapshot {
                    source_url,
                    ..CatalogSnapshot::default()
                })),
                refresh_lock: tokio::sync::Mutex::new(()),
                refresh_state: Mutex::new(RefreshState::default()),
                trim_namespaces: RwLock::new(HashSet::new()),
            }),
        }
    }

    /// Empty service with default configuration: every query misses until
    /// the first successful refresh. Hosts that never wire the catalog
    /// (tests, embedded use) share this inert handle.
    pub fn empty() -> Self {
        Self::new(CatalogConfig::default())
    }

    /// The configuration this service fetches with.
    pub fn config(&self) -> &CatalogConfig {
        &self.inner.config
    }

    /// Current snapshot status, including refresh bookkeeping.
    pub fn status(&self) -> CatalogStatus {
        let snapshot = self.snapshot();
        let state = self
            .inner
            .refresh_state
            .lock()
            .expect("catalog refresh state lock");
        CatalogStatus {
            available: !snapshot.metadata.is_empty(),
            source_url: snapshot.source_url.clone(),
            fetched_at_ms: snapshot.fetched_at_ms,
            etag: snapshot.etag.clone(),
            last_modified: snapshot.last_modified.clone(),
            upstream_count: snapshot.upstream_count,
            retained_count: snapshot.metadata.len(),
            provider_counts: snapshot.provider_counts.clone(),
            refreshing: state.refreshing,
            last_error: state.last_error.clone(),
            last_refresh_duration_ms: state.last_refresh_duration_ms,
        }
    }

    fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.inner
            .snapshot
            .read()
            .expect("catalog snapshot lock")
            .clone()
    }

    /// Announce the trim namespace set for subsequent background
    /// refreshes. Explicit `refresh` calls update it as well.
    pub fn set_trim_namespaces(&self, namespaces: impl IntoIterator<Item = String>) {
        *self
            .inner
            .trim_namespaces
            .write()
            .expect("catalog trim namespaces lock") = namespaces.into_iter().collect();
    }

    /// Refresh with the trim namespace set currently announced on the
    /// service. Used by background schedules so they follow provider
    /// registrations made after bootstrap without holding a stale set.
    pub async fn refresh_current(&self) -> Result<CatalogRefreshOutcome, String> {
        let namespaces = self
            .inner
            .trim_namespaces
            .read()
            .expect("catalog trim namespaces lock")
            .clone();
        self.refresh(&namespaces).await
    }

    /// Fetch, trim, and atomically install a fresh snapshot.
    ///
    /// `namespaces` is the trim set for this refresh: the LiteLLM
    /// namespaces of the currently served providers. On any failure
    /// (network, size, parse, empty trim) the held snapshot keeps
    /// serving and the error is returned. Concurrent calls serialize;
    /// a queued caller revalidates against the fresh snapshot and
    /// normally answers `Unchanged`.
    pub async fn refresh(
        &self,
        namespaces: &HashSet<String>,
    ) -> Result<CatalogRefreshOutcome, String> {
        self.set_trim_namespaces(namespaces.iter().cloned());
        let _guard = self.inner.refresh_lock.lock().await;
        self.set_refreshing(true);
        let started = Instant::now();
        let result = self.refresh_locked(namespaces).await;
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        {
            let mut state = self
                .inner
                .refresh_state
                .lock()
                .expect("catalog refresh state lock");
            state.refreshing = false;
            state.last_refresh_duration_ms = Some(duration_ms);
            match &result {
                Ok(_) => state.last_error = None,
                Err(error) => state.last_error = Some(error.clone()),
            }
        }
        match result {
            Err(error) => Err(error),
            Ok(CatalogRefreshOutcome::Updated {
                upstream_count,
                retained_count,
                provider_counts,
                ..
            }) => Ok(CatalogRefreshOutcome::Updated {
                upstream_count,
                retained_count,
                provider_counts,
                duration_ms,
            }),
            Ok(CatalogRefreshOutcome::Unchanged { retained_count, .. }) => {
                Ok(CatalogRefreshOutcome::Unchanged {
                    retained_count,
                    duration_ms,
                })
            }
        }
    }

    async fn refresh_locked(
        &self,
        namespaces: &HashSet<String>,
    ) -> Result<CatalogRefreshOutcome, String> {
        let current = self.snapshot();
        let request = CatalogFetchRequest {
            url: self.inner.config.source_url.clone(),
            etag: current.etag.clone(),
            last_modified: current.last_modified.clone(),
            timeout: self.inner.config.timeout,
            max_response_bytes: self.inner.config.max_response_bytes,
            proxy: self.inner.config.proxy.clone(),
        };
        match self.inner.fetcher.fetch(&request).await? {
            CatalogFetchOutcome::NotModified => Ok(CatalogRefreshOutcome::Unchanged {
                retained_count: current.metadata.len(),
                duration_ms: 0,
            }),
            CatalogFetchOutcome::Body {
                text,
                etag,
                last_modified,
            } => {
                let snapshot = build_snapshot(
                    &text,
                    namespaces,
                    &self.inner.config.source_url,
                    etag,
                    last_modified,
                )?;
                let outcome = CatalogRefreshOutcome::Updated {
                    upstream_count: snapshot.upstream_count,
                    retained_count: snapshot.metadata.len(),
                    provider_counts: snapshot.provider_counts.clone(),
                    duration_ms: 0,
                };
                *self.inner.snapshot.write().expect("catalog snapshot lock") = Arc::new(snapshot);
                Ok(outcome)
            }
        }
    }

    fn set_refreshing(&self, refreshing: bool) {
        self.inner
            .refresh_state
            .lock()
            .expect("catalog refresh state lock")
            .refreshing = refreshing;
    }

    /// Metadata for one model name, qualified key first, canonical short
    /// name second. The returned id echoes the requested model name.
    pub fn metadata_for(&self, model: &str) -> Option<ModelMetadata> {
        self.metadata_for_namespace(None, model)
    }

    /// Metadata for one model with an already-resolved LiteLLM namespace.
    /// A provider-qualified model name resolves by its own key; otherwise
    /// the namespace-qualified key wins over the canonical short name.
    pub fn metadata_for_namespace(
        &self,
        namespace: Option<&str>,
        model: &str,
    ) -> Option<ModelMetadata> {
        let snapshot = self.snapshot();
        lookup_metadata(&snapshot.metadata, namespace, model)
    }

    /// Metadata for every `(namespace, model)` pair in input order.
    /// Unknown models are skipped, matching the historical batch lookup.
    pub fn metadata_for_namespaces(&self, pairs: &[(Option<&str>, &str)]) -> Vec<ModelMetadata> {
        let snapshot = self.snapshot();
        pairs
            .iter()
            .filter_map(|(namespace, model)| lookup_metadata(&snapshot.metadata, *namespace, model))
            .collect()
    }

    /// Trimmed model list for one LiteLLM namespace, with the namespace
    /// prefix stripped to bare model ids. Used as the discovery fallback
    /// for built-in providers whose live discovery is disabled, failing,
    /// or empty.
    pub fn models_for_namespace(&self, namespace: &str) -> Vec<ModelInfo> {
        let snapshot = self.snapshot();
        snapshot
            .models_by_namespace
            .get(&normalize_namespace(namespace))
            .cloned()
            .unwrap_or_default()
    }

    /// Price for one model under an optional LiteLLM namespace, using the
    /// same qualified-then-canonical key order as metadata lookup. Only
    /// entries that actually carry price fields have a projection;
    /// unpriced entries return `None` instead of a zero price.
    pub fn price_for_namespace(
        &self,
        namespace: Option<&str>,
        model: &str,
    ) -> Option<ResolvedPricing> {
        let snapshot = self.snapshot();
        lookup_key(&snapshot.pricing, namespace, model)
    }
}

impl PricingResolver for LiteLlmCatalogService {
    /// The provider argument is a LiteLLM namespace: the mapped pricing
    /// resolver translates local provider ids before delegating here, and
    /// a local id that was never translated simply misses the qualified
    /// lookup and falls back to the canonical entry.
    fn resolve(&self, provider: Option<&str>, model: &str) -> Option<ResolvedPricing> {
        self.price_for_namespace(provider, model)
    }
}

/// Trimmed upstream entry: only the fields the projections read. Unknown
/// fields are ignored so upstream schema additions never break trimming,
/// and every scalar is optional so a missing or null field degrades to
/// "absent" instead of failing the whole snapshot.
#[derive(Debug, Clone, Default, Deserialize)]
struct LiteLlmEntry {
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    litellm_provider: Option<String>,
    #[serde(default)]
    max_input_tokens: Option<u64>,
    #[serde(default)]
    max_output_tokens: Option<u64>,
    #[serde(default)]
    supports_vision: Option<bool>,
    #[serde(default)]
    supports_reasoning: Option<bool>,
    #[serde(default)]
    supported_modalities: Vec<String>,
    #[serde(default)]
    reasoning_effort_levels: Vec<String>,
    #[serde(default)]
    input_cost_per_token: Option<f64>,
    #[serde(default)]
    output_cost_per_token: Option<f64>,
    #[serde(default)]
    cache_read_input_token_cost: Option<f64>,
    #[serde(default)]
    cache_creation_input_token_cost: Option<f64>,
    #[serde(default)]
    cache_creation_input_token_cost_5m: Option<f64>,
    #[serde(default)]
    cache_creation_input_token_cost_above_1hr: Option<f64>,
    #[serde(default)]
    tiered_pricing: Option<Vec<TieredPricingEntry>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct TieredPricingEntry {
    #[serde(default)]
    input_cost_per_token: Option<f64>,
    #[serde(default)]
    output_cost_per_token: Option<f64>,
    #[serde(default)]
    range: Vec<f64>,
}

impl LiteLlmEntry {
    /// Whether the entry explicitly carries any price field. Entries
    /// without one contribute metadata only; pricing them at zero would
    /// present an unknown price as free. An explicit zero price is kept as
    /// a real zero-cost projection.
    fn has_price(&self) -> bool {
        self.input_cost_per_token.is_some()
            || self.output_cost_per_token.is_some()
            || self.cache_read_input_token_cost.is_some()
            || self.cache_creation_input_token_cost.is_some()
            || self.cache_creation_input_token_cost_5m.is_some()
            || self.cache_creation_input_token_cost_above_1hr.is_some()
            || self
                .tiered_pricing
                .as_ref()
                .is_some_and(|tiers| !tiers.is_empty())
    }

    /// Per-million-token pricing projection. LiteLLM stores per-token
    /// costs; tiered entries without a base price take their first tier
    /// as the base rate, matching the historical conversion.
    fn to_resolved(&self) -> ResolvedPricing {
        let tiers = self.tiered_pricing.as_ref().map(|entries| {
            entries
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    let up_to_tokens = if index + 1 == entries.len() {
                        None
                    } else {
                        entry
                            .range
                            .get(1)
                            .copied()
                            .filter(|v| *v > 0.0)
                            .map(|v| v as u64)
                    };
                    llm_token::TokenPricingTier {
                        up_to_tokens,
                        input_per_mtok: entry.input_cost_per_token.unwrap_or(0.0) * 1_000_000.0,
                        output_per_mtok: entry.output_cost_per_token.unwrap_or(0.0) * 1_000_000.0,
                    }
                })
                .collect::<Vec<_>>()
        });
        let (base_input, base_output) =
            match (self.input_cost_per_token, self.output_cost_per_token) {
                (Some(input), Some(output)) => (input * 1_000_000.0, output * 1_000_000.0),
                _ => match self.tiered_pricing.as_ref().and_then(|t| t.first()) {
                    Some(first) => (
                        first.input_cost_per_token.unwrap_or(0.0) * 1_000_000.0,
                        first.output_cost_per_token.unwrap_or(0.0) * 1_000_000.0,
                    ),
                    None => (
                        self.input_cost_per_token.unwrap_or(0.0) * 1_000_000.0,
                        self.output_cost_per_token.unwrap_or(0.0) * 1_000_000.0,
                    ),
                },
            };
        let cache_read_per_mtok = self.cache_read_input_token_cost.map(|v| v * 1_000_000.0);
        // Prefer the explicit 5m write rate, then the generic creation rate.
        let cache_write_5m_per_mtok = self
            .cache_creation_input_token_cost_5m
            .or(self.cache_creation_input_token_cost)
            .map(|v| v * 1_000_000.0);
        // Keep the 1h rate optional: cost computation falls back to the 5m
        // write rate when the table has no distinct extended-retention price.
        let cache_write_1h_per_mtok = self
            .cache_creation_input_token_cost_above_1hr
            .map(|v| v * 1_000_000.0);
        // Presence of a cache-creation cost implies Anthropic-style accounting
        // where prompt_tokens excludes cache tokens.
        let scope = if self.cache_creation_input_token_cost.is_some()
            || self.cache_creation_input_token_cost_5m.is_some()
            || self.cache_creation_input_token_cost_above_1hr.is_some()
        {
            llm_token::CacheTokenScope::SeparateFromPrompt
        } else {
            llm_token::CacheTokenScope::IncludedInPrompt
        };
        ResolvedPricing {
            pricing: llm_token::TokenPricing {
                input_per_mtok: base_input,
                output_per_mtok: base_output,
                cache_read_per_mtok,
                cache_write_5m_per_mtok,
                cache_write_1h_per_mtok,
                audio_input_per_second: None,
                audio_output_per_million_chars: None,
                tiers,
            },
            scope,
        }
    }
}

/// Normalize a LiteLLM namespace for set membership and key building.
fn normalize_namespace(namespace: &str) -> String {
    namespace.trim().to_ascii_lowercase()
}

/// Build the trimmed snapshot from one fetched table. Pure: callers own
/// fetching, timing, and installation. Fails on invalid JSON and on a
/// trim that retains nothing, so a bad refresh never replaces a good
/// snapshot with an empty one.
fn build_snapshot(
    json: &str,
    namespaces: &HashSet<String>,
    source_url: &str,
    etag: Option<String>,
    last_modified: Option<String>,
) -> Result<CatalogSnapshot, String> {
    let allowed: HashSet<String> = namespaces
        .iter()
        .map(|ns| normalize_namespace(ns))
        .collect();
    let raw: HashMap<String, serde_json::Value> =
        serde_json::from_str(json).map_err(|error| format!("invalid catalog JSON: {error}"))?;
    let upstream_count = raw.len();
    let mut metadata: HashMap<String, ModelMetadata> = HashMap::new();
    let mut pricing: HashMap<String, ResolvedPricing> = HashMap::new();
    let mut key_namespace: HashMap<String, String> = HashMap::new();
    let mut provider_counts: BTreeMap<String, usize> = BTreeMap::new();

    for (key, value) in &raw {
        // `sample_spec` documents the schema with string placeholders; it
        // is not a model.
        if key == "sample_spec" {
            continue;
        }
        let Some(object) = value.as_object() else {
            continue;
        };
        let Ok(entry) =
            serde_json::from_value::<LiteLlmEntry>(serde_json::Value::Object(object.clone()))
        else {
            continue;
        };
        let mode = entry.mode.as_deref().unwrap_or_default();
        if !matches!(mode, "chat" | "responses" | "image_generation") {
            continue;
        }
        let declared = entry
            .litellm_provider
            .as_deref()
            .map(normalize_namespace)
            .filter(|ns| !ns.is_empty());
        let namespace = match declared {
            Some(namespace) => Some(namespace),
            None => key
                .split_once('/')
                .map(|(prefix, _)| normalize_namespace(prefix))
                .filter(|ns| !ns.is_empty()),
        };
        let Some(namespace) = namespace.filter(|ns| allowed.contains(ns)) else {
            continue;
        };
        let Some(meta) = build_metadata(key, &entry, &namespace) else {
            continue;
        };
        *provider_counts.entry(namespace.clone()).or_insert(0) += 1;
        key_namespace.insert(key.clone(), namespace);
        if entry.has_price() {
            pricing.insert(key.clone(), entry.to_resolved());
        }
        metadata.insert(key.clone(), meta);
    }

    if metadata.is_empty() {
        return Err("catalog trimmed to zero entries for the served namespaces".to_string());
    }

    // Model-list projection: qualified keys first so a provider-specific
    // entry wins the bare id it shares with the canonical entry.
    let mut models_by_namespace: HashMap<String, Vec<ModelInfo>> = HashMap::new();
    let mut seen: HashMap<String, HashSet<String>> = HashMap::new();
    let mut retained: Vec<(&String, &String)> = key_namespace.iter().collect();
    retained.sort_by(|(a_key, _), (b_key, _)| {
        let a_qualified = a_key.contains('/');
        let b_qualified = b_key.contains('/');
        b_qualified.cmp(&a_qualified).then_with(|| a_key.cmp(b_key))
    });
    for (key, namespace) in retained {
        let Some(meta) = metadata.get(key) else {
            continue;
        };
        let bare_id = key
            .strip_prefix(&format!("{namespace}/"))
            .unwrap_or(key.as_str())
            .to_string();
        let bucket_seen = seen.entry(namespace.clone()).or_default();
        if !bucket_seen.insert(bare_id.clone()) {
            continue;
        }
        models_by_namespace
            .entry(namespace.clone())
            .or_default()
            .push(ModelInfo {
                id: bare_id,
                name: None,
                context_window_size: meta.context_window,
                max_output_tokens: meta.max_output_tokens,
                metadata: None,
            });
    }
    for models in models_by_namespace.values_mut() {
        models.sort_by(|a, b| a.id.cmp(&b.id));
    }

    Ok(CatalogSnapshot {
        metadata,
        pricing,
        models_by_namespace,
        source_url: source_url.to_string(),
        fetched_at_ms: Some(now_ms()),
        etag,
        last_modified,
        upstream_count,
        provider_counts,
    })
}

fn build_metadata(key: &str, entry: &LiteLlmEntry, namespace: &str) -> Option<ModelMetadata> {
    let model_type = match entry.mode.as_deref().unwrap_or_default() {
        "chat" | "responses" => ModelType::Chat,
        "image_generation" => ModelType::Image,
        _ => return None,
    };
    let image = entry.supports_vision.unwrap_or(false)
        || entry
            .supported_modalities
            .iter()
            .any(|m| m.eq_ignore_ascii_case("image"));
    Some(ModelMetadata {
        id: key.to_string(),
        provider_id: namespace.to_string(),
        model_type,
        format: Some(format_for_provider(namespace)),
        context_window: entry.max_input_tokens.and_then(nonzero_u32),
        max_output_tokens: entry.max_output_tokens.and_then(nonzero_u32),
        input_modalities: if image {
            vec![InputModality::Text, InputModality::Image]
        } else {
            vec![InputModality::Text]
        },
        reasoning: entry.supports_reasoning.unwrap_or(false),
        thinking_levels: entry
            .reasoning_effort_levels
            .iter()
            .filter_map(|level| parse_thinking_level(level))
            .collect(),
    })
}

fn parse_thinking_level(value: &str) -> Option<ThinkingLevel> {
    match value.trim().to_ascii_lowercase().as_str() {
        "none" => Some(ThinkingLevel::None),
        "minimal" => Some(ThinkingLevel::Minimal),
        "low" => Some(ThinkingLevel::Low),
        "medium" => Some(ThinkingLevel::Medium),
        "high" => Some(ThinkingLevel::High),
        "xhigh" => Some(ThinkingLevel::Xhigh),
        "max" => Some(ThinkingLevel::Max),
        _ => None,
    }
}

fn nonzero_u32(value: u64) -> Option<u32> {
    u32::try_from(value).ok().filter(|v| *v > 0)
}

/// Wire format guess from the LiteLLM provider namespace. Anthropic and
/// Gemini families keep their native protocols; every other provider is
/// served through the OpenAI-compatible default. The hint is informational
/// only and never rewires a profile.
fn format_for_provider(namespace: &str) -> LlmFormat {
    let provider = namespace.to_ascii_lowercase();
    if provider.contains("anthropic") {
        LlmFormat::Anthropic
    } else if provider.contains("gemini") || provider.contains("vertex") {
        LlmFormat::GeminiNative
    } else {
        LlmFormat::OpenaiChat
    }
}

fn lookup_metadata(
    table: &HashMap<String, ModelMetadata>,
    namespace: Option<&str>,
    model: &str,
) -> Option<ModelMetadata> {
    let entry = lookup_entry(table, namespace, model)?;
    let mut meta = entry.clone();
    meta.id = model.to_string();
    Some(meta)
}

fn lookup_key<T>(table: &HashMap<String, T>, namespace: Option<&str>, model: &str) -> Option<T>
where
    T: Clone,
{
    lookup_entry(table, namespace, model).cloned()
}

/// Qualified-then-canonical lookup shared by metadata and pricing: an
/// already-qualified model name resolves by its own key; otherwise the
/// namespace-qualified key wins over the canonical short name.
fn lookup_entry<'a, T>(
    table: &'a HashMap<String, T>,
    namespace: Option<&str>,
    model: &str,
) -> Option<&'a T> {
    if model.contains('/') {
        if let Some(entry) = table.get(model) {
            return Some(entry);
        }
    }
    if let Some(namespace) = namespace {
        if !model.contains('/') {
            let qualified = format!("{}/{model}", normalize_namespace(namespace));
            if let Some(entry) = table.get(&qualified) {
                return Some(entry);
            }
        }
    }
    table.get(model)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Programmable fetcher: queued outcomes, recorded requests.
    struct FakeFetcher {
        outcomes: Mutex<VecDeque<Result<CatalogFetchOutcome, String>>>,
        requests: Mutex<Vec<CatalogFetchRequest>>,
    }

    impl FakeFetcher {
        fn new(outcomes: Vec<Result<CatalogFetchOutcome, String>>) -> Arc<Self> {
            Arc::new(Self {
                outcomes: Mutex::new(outcomes.into_iter().collect()),
                requests: Mutex::new(Vec::new()),
            })
        }

        fn request_count(&self) -> usize {
            self.requests.lock().expect("requests lock").len()
        }

        fn last_request(&self) -> CatalogFetchRequest {
            self.requests
                .lock()
                .expect("requests lock")
                .last()
                .expect("a fetch happened")
                .clone()
        }
    }

    #[async_trait::async_trait]
    impl CatalogFetcher for FakeFetcher {
        async fn fetch(
            &self,
            request: &CatalogFetchRequest,
        ) -> Result<CatalogFetchOutcome, String> {
            self.requests
                .lock()
                .expect("requests lock")
                .push(request.clone());
            self.outcomes
                .lock()
                .expect("outcomes lock")
                .pop_front()
                .expect("fake fetcher outcome queued")
        }
    }

    fn namespaces(values: &[&str]) -> HashSet<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    fn body(text: &str) -> Result<CatalogFetchOutcome, String> {
        Ok(CatalogFetchOutcome::Body {
            text: text.to_string(),
            etag: Some("\"v1\"".to_string()),
            last_modified: Some("Wed, 01 Jan 2025 00:00:00 GMT".to_string()),
        })
    }

    const FIXTURE: &str = r#"{
        "sample_spec": {"mode": "chat"},
        "gpt-4o": {
            "mode": "chat", "litellm_provider": "openai",
            "max_input_tokens": 128000, "max_output_tokens": 16384,
            "supports_vision": true,
            "input_cost_per_token": 0.0000025, "output_cost_per_token": 0.00001
        },
        "openai/gpt-4o": {
            "mode": "chat", "litellm_provider": "OpenAI",
            "max_input_tokens": 111000, "max_output_tokens": 16384,
            "supports_vision": true,
            "input_cost_per_token": 0.000003, "output_cost_per_token": 0.000012
        },
        "openai/unpriced-model": {
            "mode": "chat", "litellm_provider": "openai",
            "max_input_tokens": 32000, "max_output_tokens": 4096
        },
        "openai/free-model": {
            "mode": "chat", "litellm_provider": "openai",
            "max_input_tokens": 8192, "max_output_tokens": 1024,
            "input_cost_per_token": 0.0, "output_cost_per_token": 0.0
        },
        "openai/tiered-model": {
            "mode": "chat", "litellm_provider": "openai",
            "max_input_tokens": 200000, "max_output_tokens": 8192,
            "tiered_pricing": [
                {"input_cost_per_token": 0.000002, "output_cost_per_token": 0.000008, "range": [0, 128000]},
                {"input_cost_per_token": 0.000004, "output_cost_per_token": 0.000016, "range": [128000, 200000]}
            ],
            "cache_read_input_token_cost": 0.00000025,
            "cache_creation_input_token_cost_5m": 0.0000025,
            "cache_creation_input_token_cost_above_1hr": 0.000004
        },
        "claude-sonnet-4-5": {
            "mode": "chat", "litellm_provider": "anthropic",
            "max_input_tokens": 200000, "max_output_tokens": 64000,
            "supports_reasoning": true,
            "reasoning_effort_levels": ["low", "high", "bogus"],
            "input_cost_per_token": 0.000003, "output_cost_per_token": 0.000015,
            "cache_creation_input_token_cost": 0.00000375
        },
        "mistral/codestral-latest": {
            "mode": "chat",
            "max_input_tokens": 256000, "max_output_tokens": 8192,
            "supports_vision": false, "supported_modalities": ["text"]
        },
        "openai/text-embedding-3-small": {
            "mode": "embedding", "litellm_provider": "openai",
            "input_cost_per_token": 0.00000002
        },
        "other/nope": {
            "mode": "chat", "litellm_provider": "other",
            "max_input_tokens": 1000,
            "input_cost_per_token": 0.000001
        },
        "broken-entry": "not an object"
    }"#;

    fn service_with_fixture() -> (LiteLlmCatalogService, Arc<FakeFetcher>) {
        let fetcher = FakeFetcher::new(vec![body(FIXTURE), body(FIXTURE)]);
        let service = LiteLlmCatalogService::with_fetcher(
            CatalogConfig::default(),
            fetcher.clone() as Arc<dyn CatalogFetcher>,
        );
        (service, fetcher)
    }

    #[tokio::test]
    async fn refresh_trims_and_projects_metadata_pricing_and_models() {
        let (service, _fetcher) = service_with_fixture();
        let outcome = service
            .refresh(&namespaces(&["openai", "anthropic", "mistral"]))
            .await
            .expect("refresh succeeds");
        let CatalogRefreshOutcome::Updated {
            upstream_count,
            retained_count,
            provider_counts,
            ..
        } = outcome
        else {
            panic!("expected Updated, got {outcome:?}");
        };
        assert_eq!(upstream_count, 11);
        assert_eq!(retained_count, 7);
        assert_eq!(provider_counts.get("openai"), Some(&5));
        assert_eq!(provider_counts.get("anthropic"), Some(&1));
        assert_eq!(provider_counts.get("mistral"), Some(&1));

        // Qualified key wins for a namespace lookup; bare lookup keeps the
        // canonical entry.
        let qualified = service
            .metadata_for_namespace(Some("openai"), "gpt-4o")
            .expect("qualified metadata");
        assert_eq!(qualified.id, "gpt-4o");
        assert_eq!(qualified.context_window, Some(111_000));
        assert!(qualified.supports_image());
        let canonical = service.metadata_for("gpt-4o").expect("canonical metadata");
        assert_eq!(canonical.context_window, Some(128_000));

        // Anthropic reasoning levels keep only recognized names.
        let claude = service
            .metadata_for("claude-sonnet-4-5")
            .expect("claude metadata");
        assert_eq!(claude.format, Some(LlmFormat::Anthropic));
        assert!(claude.reasoning);
        assert_eq!(
            claude.thinking_levels,
            vec![ThinkingLevel::Low, ThinkingLevel::High]
        );

        // Namespace from the key prefix alone (no litellm_provider field).
        let codestral = service
            .metadata_for_namespace(Some("mistral"), "codestral-latest")
            .expect("gateway metadata");
        assert_eq!(codestral.context_window, Some(256_000));

        // Non-chat modes and unlisted namespaces never resolve.
        assert!(service.metadata_for("text-embedding-3-small").is_none());
        assert!(service.metadata_for("nope").is_none());
        assert!(service.metadata_for("sample_spec").is_none());

        // Pricing: qualified entry wins; unpriced entries have no price.
        let price = service
            .price_for_namespace(Some("openai"), "gpt-4o")
            .expect("gpt-4o price");
        assert_eq!(price.pricing.input_per_mtok, 3.0);
        assert!(service
            .price_for_namespace(Some("openai"), "unpriced-model")
            .is_none());
        // Explicit zero prices stay a real zero-cost projection instead of
        // being treated as an unknown price.
        let free = service
            .price_for_namespace(Some("openai"), "free-model")
            .expect("explicit zero price");
        assert_eq!(free.pricing.input_per_mtok, 0.0);
        assert_eq!(free.pricing.output_per_mtok, 0.0);

        // Tiered entry: base rate from the first tier, cache split kept.
        let tiered = service
            .price_for_namespace(Some("openai"), "tiered-model")
            .expect("tiered price");
        assert_eq!(tiered.pricing.input_per_mtok, 2.0);
        assert_eq!(tiered.pricing.output_per_mtok, 8.0);
        assert_eq!(tiered.pricing.tiers.as_ref().expect("tiers").len(), 2);
        assert_eq!(tiered.pricing.cache_read_per_mtok, Some(0.25));
        assert_eq!(tiered.pricing.cache_write_5m_per_mtok, Some(2.5));
        assert_eq!(tiered.pricing.cache_write_1h_per_mtok, Some(4.0));
        assert_eq!(tiered.scope, llm_token::CacheTokenScope::SeparateFromPrompt);

        // Model list: bare ids, qualified entry winning the duplicate.
        let models = service.models_for_namespace("openai");
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["free-model", "gpt-4o", "tiered-model", "unpriced-model"]
        );
        let gpt4o = models
            .iter()
            .find(|m| m.id == "gpt-4o")
            .expect("gpt-4o listed");
        assert_eq!(gpt4o.context_window_size, Some(111_000));
        assert!(service.models_for_namespace("other").is_empty());

        let status = service.status();
        assert!(status.available);
        assert_eq!(status.retained_count, 7);
        assert_eq!(status.upstream_count, 11);
        assert_eq!(status.last_error, None);
    }

    #[tokio::test]
    async fn refresh_current_reuses_the_latest_announced_trim_namespaces() {
        let fetcher = FakeFetcher::new(vec![body(FIXTURE), body(FIXTURE), body(FIXTURE)]);
        let service = LiteLlmCatalogService::with_fetcher(
            CatalogConfig::default(),
            fetcher.clone() as Arc<dyn CatalogFetcher>,
        );
        service.set_trim_namespaces(namespaces(&["anthropic"]));
        let outcome = service.refresh_current().await.expect("startup refresh");
        assert!(matches!(
            outcome,
            CatalogRefreshOutcome::Updated {
                retained_count: 1,
                ..
            }
        ));
        assert!(service.metadata_for("claude-sonnet-4-5").is_some());
        assert!(service.metadata_for("gpt-4o").is_none());

        // An explicit refresh announces its own trim set for later
        // background runs to reuse.
        service
            .refresh(&namespaces(&["openai"]))
            .await
            .expect("explicit refresh");
        let outcome = service.refresh_current().await.expect("periodic refresh");
        let CatalogRefreshOutcome::Updated {
            provider_counts, ..
        } = outcome
        else {
            panic!("expected Updated, got {outcome:?}");
        };
        assert_eq!(provider_counts.get("openai"), Some(&5));
        assert!(provider_counts.get("anthropic").is_none());
        assert_eq!(fetcher.request_count(), 3);
    }

    #[tokio::test]
    async fn failed_and_empty_refreshes_keep_the_held_snapshot() {
        let fetcher = FakeFetcher::new(vec![
            body(FIXTURE),
            Err("network down".to_string()),
            body(r#"{"other/x": {"mode": "chat", "litellm_provider": "other"}}"#),
            Ok(CatalogFetchOutcome::NotModified),
        ]);
        let service = LiteLlmCatalogService::with_fetcher(
            CatalogConfig::default(),
            fetcher.clone() as Arc<dyn CatalogFetcher>,
        );
        let allowed = namespaces(&["openai", "anthropic", "mistral"]);
        service.refresh(&allowed).await.expect("first refresh");

        let error = service
            .refresh(&allowed)
            .await
            .expect_err("network failure surfaces");
        assert!(error.contains("network down"), "{error}");
        assert!(service.metadata_for("gpt-4o").is_some());
        assert_eq!(service.status().last_error.as_deref(), Some("network down"));

        let error = service
            .refresh(&allowed)
            .await
            .expect_err("empty trim surfaces");
        assert!(error.contains("zero entries"), "{error}");
        assert!(service.metadata_for("gpt-4o").is_some());

        let outcome = service
            .refresh(&allowed)
            .await
            .expect("conditional refresh succeeds");
        assert!(matches!(outcome, CatalogRefreshOutcome::Unchanged { .. }));
        // Validators from the successful fetch ride the conditional request.
        let request = fetcher.last_request();
        assert_eq!(request.etag.as_deref(), Some("\"v1\""));
        assert_eq!(service.status().last_error, None);
    }

    #[tokio::test]
    async fn concurrent_refreshes_serialize_behind_one_download() {
        let fetcher = FakeFetcher::new(vec![body(FIXTURE), Ok(CatalogFetchOutcome::NotModified)]);
        let service = LiteLlmCatalogService::with_fetcher(
            CatalogConfig::default(),
            fetcher.clone() as Arc<dyn CatalogFetcher>,
        );
        let allowed = namespaces(&["openai", "anthropic", "mistral"]);
        let first = service.clone();
        let second = service.clone();
        let allowed_first = allowed.clone();
        let allowed_second = allowed.clone();
        let (one, two) = tokio::join!(
            async move { first.refresh(&allowed_first).await },
            async move { second.refresh(&allowed_second).await }
        );
        let outcomes = vec![one.expect("first refresh"), two.expect("second refresh")];
        assert!(
            outcomes
                .iter()
                .any(|o| matches!(o, CatalogRefreshOutcome::Updated { .. })),
            "one caller downloads: {outcomes:?}"
        );
        assert!(
            outcomes
                .iter()
                .any(|o| matches!(o, CatalogRefreshOutcome::Unchanged { .. })),
            "the queued caller revalidates: {outcomes:?}"
        );
        assert_eq!(fetcher.request_count(), 2);
        assert!(service.metadata_for("gpt-4o").is_some());
    }

    #[test]
    fn empty_service_misses_every_query() {
        let service = LiteLlmCatalogService::empty();
        assert!(!service.status().available);
        assert!(service.metadata_for("gpt-4o").is_none());
        assert!(service
            .price_for_namespace(Some("openai"), "gpt-4o")
            .is_none());
        assert!(service.models_for_namespace("openai").is_empty());
    }

    #[test]
    fn pricing_resolver_trait_delegates_to_namespace_lookup() {
        let fetcher = FakeFetcher::new(vec![body(FIXTURE)]);
        let service = LiteLlmCatalogService::with_fetcher(
            CatalogConfig::default(),
            fetcher as Arc<dyn CatalogFetcher>,
        );
        // Synchronous query path before any refresh: no snapshot, no price.
        assert!(service.resolve(Some("openai"), "gpt-4o").is_none());
        assert!(service.resolve(None, "gpt-4o").is_none());
    }
}
