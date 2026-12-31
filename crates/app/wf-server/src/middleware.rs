//! Server middleware: request logging, CORS, auth and per-IP rate
//! limiting. Every layer no-ops unless its
//! config is enabled, so the default (env-driven) configuration keeps the
//! API surface open by default.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Router;
use serde::Deserialize;

use wf_config::env::{env_parse_bool, env_parse_int, env_parse_list, EnvValue};
use wf_config::error::ConfigResult;

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------
///
/// File layer (`{settings_dir}/server/*.toml` and
/// `{project_root}/.wf/server/*.toml`) fills non-secret fields; environment
/// overrides the fields it supports; API keys come from the `API_KEYS`
/// environment variable only and never from files.
/// File name of the auth middleware config inside the server directory.
pub const AUTH_CONFIG_FILE: &str = "auth.toml";
/// File name of the rate-limit middleware config inside the server directory.
pub const RATE_LIMIT_CONFIG_FILE: &str = "rate-limit.toml";
/// File name of the CORS middleware config inside the server directory.
pub const CORS_CONFIG_FILE: &str = "cors.toml";

/// Environment variable carrying the server password. Secrets stay
/// env-only and never enter the file layer.
pub const SERVER_PASSWORD_ENV_VAR: &str = "WF_SERVER_PASSWORD";

#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub enabled: bool,
    pub api_keys: Vec<String>,
    pub password: Option<String>,
    pub header_name: String,
    pub allow_query_param: bool,
    pub query_param_name: String,
    pub excluded_paths: Vec<String>,
}

impl AuthConfig {
    /// Overlay the environment-supported fields (`AUTH_ENABLED`, `API_KEYS`,
    /// `WF_SERVER_PASSWORD`). Keys stay env-only: the file layer has no key field by design.
    /// Parsing reuses the shared `wf_config::env` parsers so bool/list
    /// semantics match the rest of the system; invalid values warn and keep
    /// the current value instead of failing startup.
    pub fn apply_env(&mut self) {
        if let Some(enabled) = read_env_bool("AUTH_ENABLED") {
            self.enabled = enabled;
        }
        if let Ok(raw) = std::env::var("API_KEYS") {
            if !raw.trim().is_empty() {
                match env_parse_list(&raw) {
                    Ok(EnvValue::List(keys)) => self.api_keys = keys,
                    Ok(_) => {}
                    Err(e) => tracing::warn!(
                        error = %e,
                        "invalid API_KEYS; keeping current keys"
                    ),
                }
            }
        }
        if let Ok(raw) = std::env::var(SERVER_PASSWORD_ENV_VAR) {
            if raw.trim().is_empty() {
                self.password = None;
            } else {
                self.password = Some(raw);
            }
        }
        if self.password_required() {
            self.enabled = true;
        }
    }

    /// Overlay non-secret fields from the file layer; `None` keeps the
    /// current value.
    fn apply_file(&mut self, file: AuthFileConfig) {
        if let Some(enabled) = file.enabled {
            self.enabled = enabled;
        }
        if let Some(header_name) = file.header_name {
            self.header_name = header_name;
        }
        if let Some(allow_query_param) = file.allow_query_param {
            self.allow_query_param = allow_query_param;
        }
        if let Some(query_param_name) = file.query_param_name {
            self.query_param_name = query_param_name;
        }
        if let Some(excluded_paths) = file.excluded_paths {
            self.excluded_paths = excluded_paths;
        }
    }
}

impl AuthConfig {
    /// Whether password protection is active.
    pub fn password_required(&self) -> bool {
        crate::auth_session::password_required(&self.password)
    }
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            api_keys: Vec::new(),
            password: None,
            header_name: "x-api-key".to_string(),
            // Query keys stay off unless explicitly enabled: header and
            // ticket handshakes cover browsers and CLIs without leaking
            // secrets into URLs and access logs.
            allow_query_param: false,
            query_param_name: "api_key".to_string(),
            excluded_paths: vec![
                "/health".to_string(),
                "/api/v1/info".to_string(),
                "/api/v1/server/connect".to_string(),
                "/".to_string(),
            ],
        }
    }
}

#[derive(Debug, Clone)]
pub struct RateLimitConfig {
    pub enabled: bool,
    pub window_ms: u64,
    pub max_requests: u64,
    pub excluded_paths: Vec<String>,
}

impl RateLimitConfig {
    /// Overlay the environment-supported fields (`RATE_LIMIT_ENABLED`,
    /// `RATE_LIMIT_WINDOW_MS`, `RATE_LIMIT_MAX_REQUESTS`). Shares the
    /// `wf_config::env` parsers and the warn-and-keep policy with auth.
    pub fn apply_env(&mut self) {
        if let Some(enabled) = read_env_bool("RATE_LIMIT_ENABLED") {
            self.enabled = enabled;
        }
        if let Some(window_ms) = read_env_u64("RATE_LIMIT_WINDOW_MS") {
            self.window_ms = window_ms;
        }
        if let Some(max_requests) = read_env_u64("RATE_LIMIT_MAX_REQUESTS") {
            self.max_requests = max_requests;
        }
    }

    /// Overlay fields from the file layer; `None` keeps the current value.
    fn apply_file(&mut self, file: RateLimitFileConfig) {
        if let Some(enabled) = file.enabled {
            self.enabled = enabled;
        }
        if let Some(window_ms) = file.window_ms {
            self.window_ms = window_ms;
        }
        if let Some(max_requests) = file.max_requests {
            self.max_requests = max_requests;
        }
        if let Some(excluded_paths) = file.excluded_paths {
            self.excluded_paths = excluded_paths;
        }
    }
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            window_ms: 60_000,
            max_requests: 100,
            excluded_paths: vec![
                "/health".to_string(),
                "/api/v1/info".to_string(),
                "/".to_string(),
            ],
        }
    }
}

#[derive(Debug, Clone)]
pub struct CorsConfig {
    pub allowed_origins: Vec<String>,
    pub allowed_methods: Vec<String>,
    pub allowed_headers: Vec<String>,
}

impl Default for CorsConfig {
    fn default() -> Self {
        Self {
            allowed_origins: vec!["*".to_string()],
            allowed_methods: vec![
                "GET".to_string(),
                "POST".to_string(),
                "PUT".to_string(),
                "DELETE".to_string(),
                "OPTIONS".to_string(),
            ],
            allowed_headers: vec![
                "Content-Type".to_string(),
                "Authorization".to_string(),
                "x-api-key".to_string(),
            ],
        }
    }
}

impl CorsConfig {
    /// Overlay fields from the file layer; `None` keeps the current value.
    /// CORS has no environment variables by design (origins are deployment
    /// data, not secrets, and belong in versioned config).
    fn apply_file(&mut self, file: CorsFileConfig) {
        if let Some(allowed_origins) = file.allowed_origins {
            self.allowed_origins = allowed_origins;
        }
        if let Some(allowed_methods) = file.allowed_methods {
            self.allowed_methods = allowed_methods;
        }
        if let Some(allowed_headers) = file.allowed_headers {
            self.allowed_headers = allowed_headers;
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ServerMiddlewareConfig {
    pub auth: AuthConfig,
    pub rate_limit: RateLimitConfig,
    pub cors: CorsConfig,
}

impl ServerMiddlewareConfig {
    /// Overlay the environment-supported fields on top of the current values.
    pub fn apply_env(&mut self) {
        self.auth.apply_env();
        self.rate_limit.apply_env();
    }

    /// Load the middleware file layer from the settings and project server
    /// directories (`auth.toml`, `rate-limit.toml`, `cors.toml`). Each file
    /// merges settings first and project second, so the project wins.
    /// Missing files fall back to defaults; a present but invalid file
    /// fails resolution so a typo cannot silently open or close the API
    /// surface.
    pub fn resolve(
        settings_server_dir: Option<&std::path::Path>,
        project_server_dir: Option<&std::path::Path>,
    ) -> ConfigResult<Self> {
        let mut config = Self::default();
        if let Some(file) = load_merged_middleware_file::<AuthFileConfig>(
            settings_server_dir,
            project_server_dir,
            AUTH_CONFIG_FILE,
        )? {
            config.auth.apply_file(file);
        }
        if let Some(file) = load_merged_middleware_file::<RateLimitFileConfig>(
            settings_server_dir,
            project_server_dir,
            RATE_LIMIT_CONFIG_FILE,
        )? {
            config.rate_limit.apply_file(file);
        }
        if let Some(file) = load_merged_middleware_file::<CorsFileConfig>(
            settings_server_dir,
            project_server_dir,
            CORS_CONFIG_FILE,
        )? {
            config.cors.apply_file(file);
        }
        config.apply_env();
        Ok(config)
    }
}

/// Partial file mirrors of the middleware configs: every field is optional
/// so files stay sparse; secrets (`api_keys`) have no file field by design.
#[derive(Debug, Clone, Default, Deserialize)]
struct AuthFileConfig {
    enabled: Option<bool>,
    header_name: Option<String>,
    allow_query_param: Option<bool>,
    query_param_name: Option<String>,
    excluded_paths: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RateLimitFileConfig {
    enabled: Option<bool>,
    window_ms: Option<u64>,
    max_requests: Option<u64>,
    excluded_paths: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct CorsFileConfig {
    allowed_origins: Option<Vec<String>>,
    allowed_methods: Option<Vec<String>>,
    allowed_headers: Option<Vec<String>>,
}

/// Read an env bool with the shared parser: unset/empty keeps the current
/// value, an invalid value warns and keeps the current value.
fn read_env_bool(name: &str) -> Option<bool> {
    let raw = std::env::var(name).ok()?;
    if raw.trim().is_empty() {
        return None;
    }
    match env_parse_bool(&raw) {
        Ok(EnvValue::Bool(v)) => Some(v),
        Ok(_) => None,
        Err(e) => {
            tracing::warn!(error = %e, var = name, "invalid env bool; keeping current value");
            None
        }
    }
}

/// Read an env uint with the shared int parser. Negative values warn and
/// keep the current value.
fn read_env_u64(name: &str) -> Option<u64> {
    let raw = std::env::var(name).ok()?;
    if raw.trim().is_empty() {
        return None;
    }
    match env_parse_int(raw.trim()) {
        Ok(EnvValue::Int(v)) => match u64::try_from(v) {
            Ok(v) => Some(v),
            Err(_) => {
                tracing::warn!(var = name, value = %raw, "negative env int; keeping current value");
                None
            }
        },
        Ok(_) => None,
        Err(e) => {
            tracing::warn!(error = %e, var = name, "invalid env int; keeping current value");
            None
        }
    }
}

/// Load and merge one middleware file from the settings layer (low) and
/// the project layer (high). Missing files fall back to `None`; a present
/// but invalid file fails.
fn load_merged_middleware_file<T>(
    settings_server_dir: Option<&std::path::Path>,
    project_server_dir: Option<&std::path::Path>,
    file_name: &str,
) -> ConfigResult<Option<T>>
where
    T: serde::de::DeserializeOwned,
{
    let mut paths = Vec::new();
    if let Some(dir) = settings_server_dir {
        paths.push(dir.join(file_name));
    }
    if let Some(dir) = project_server_dir {
        paths.push(dir.join(file_name));
    }
    wf_config::layered::load_optional_merged_config(&paths, "middleware")
}

// ---------------------------------------------------------------------------
// Composition
// ---------------------------------------------------------------------------

/// Apply all middleware layers to `router`. Request order: request logging
/// (outermost) → CORS → auth → rate limit (innermost).
pub(crate) fn apply<S>(router: Router<S>, config: Arc<ServerMiddlewareConfig>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let router = router.layer(axum::middleware::from_fn(request_logging));
    let cfg = Arc::clone(&config);
    let router = router.layer(axum::middleware::from_fn(move |req, next| {
        cors_middleware(Arc::clone(&cfg), req, next)
    }));
    // Shutdown guard sits just inside CORS/logging and outside auth: once the
    // stopping flag is set, new work is refused before it reaches a domain
    // handler, while reads and in-flight execution control still pass.
    let router = router.layer(axum::middleware::from_fn(shutdown_guard_middleware));
    let cfg = Arc::clone(&config);
    let router = router.layer(axum::middleware::from_fn(move |req, next| {
        auth_middleware(Arc::clone(&cfg), req, next)
    }));
    let cfg = Arc::clone(&config);
    router.layer(axum::middleware::from_fn(move |req, next| {
        rate_limit_middleware(Arc::clone(&cfg), req, next)
    }))
}

// ---------------------------------------------------------------------------
// Shutdown guard (503 on new work)
// ---------------------------------------------------------------------------

/// Which requests count as "new work" and must be refused once the process
/// starts draining. Kept as a pure function so the exact allow/deny surface is
/// pinned by tests. Reads, health/status/metrics and execution control needed
/// to converge an in-flight run (cancel/pause/resume) are always allowed.
pub(crate) fn is_new_workload(method: &Method, path: &str) -> bool {
    // Strip any query string for matching.
    let path = path.split('?').next().unwrap_or(path);
    let is_post = method == Method::POST;

    // SSE subscriptions and websocket upgrades are long-lived: never accept
    // a fresh one while draining.
    if path == "/api/v1/events/stream" || path.ends_with("/attach") || path == "/ws" {
        return true;
    }

    if !is_post {
        return false;
    }

    // Execution launch points. `run`/`stream`/`dispatch` start agent loops,
    // `execute`/`rerun` start workflows, chat starts a multi-turn executor.
    // Matching on the trailing segment keeps this stable under id changes.
    let launch_suffixes = ["/run", "/stream", "/dispatch", "/execute", "/rerun"];
    if launch_suffixes.iter().any(|suffix| path.ends_with(suffix)) {
        return true;
    }
    // POST /api/v1/chat starts a chat execution (no trailing verb to match).
    if path == "/api/v1/chat" {
        return true;
    }
    // Submitting a deployment is long-running and mutates the remote host;
    // never admit a fresh one while draining. Read-only plan/probe endpoints
    // stay available so operators can still observe during the drain.
    if path.ends_with("/deploy") || path.ends_with("/deploy/jobs") {
        return true;
    }
    false
}

/// Reject new execution/stream work with 503 during the shutdown drain.
/// The flag is set at the very start of `ServerHandle::shutdown`, before the
/// graceful-shutdown signal, so there is no window where new work is admitted
/// but never drained.
async fn shutdown_guard_middleware(req: Request<Body>, next: Next) -> Response {
    if crate::api::system::server::is_server_stopping()
        && is_new_workload(req.method(), req.uri().path())
    {
        tracing::warn!(target: "wf_server", method = %req.method(), path = %req.uri().path(), "rejecting new work during shutdown");
        return crate::envelope::service_unavailable("server is shutting down");
    }
    next.run(req).await
}

// ---------------------------------------------------------------------------
// Request metrics
// ---------------------------------------------------------------------------

/// Layer HTTP request metrics onto `router`. Must be applied as a route
/// layer (inside routing) so the templated path is visible; raw paths with
/// identifiers are never recorded.
#[cfg(feature = "metrics")]
pub(crate) fn with_request_metrics<S>(
    router: Router<S>,
    http: Option<Arc<wf_metrics::HttpMetricsCollector>>,
) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let Some(http) = http else {
        return router;
    };
    router.route_layer(axum::middleware::from_fn(move |req, next| {
        request_metrics(http.clone(), req, next)
    }))
}

#[cfg(feature = "metrics")]
async fn request_metrics(
    http: Arc<wf_metrics::HttpMetricsCollector>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let start = Instant::now();
    let method = req.method().to_string();
    let route = req
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map(|matched| matched.as_str().to_owned())
        .unwrap_or_else(|| "unmatched".to_string());
    let response = next.run(req).await;
    let class = match response.status().as_u16() {
        200..=299 => "2xx",
        400..=499 => "4xx",
        500..=599 => "5xx",
        _ => "other",
    };
    http.record_request(&method, &route, class, start.elapsed().as_millis() as f64);
    response
}

// ---------------------------------------------------------------------------
// Request logging
// ---------------------------------------------------------------------------

async fn request_logging(req: Request<Body>, next: Next) -> Response {
    let start = Instant::now();
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let response = next.run(req).await;
    match response.status().as_u16() {
        500.. => tracing::error!(
            target: "wf_server",
            method = %method,
            path = %path,
            status = response.status().as_u16(),
            duration_ms = start.elapsed().as_millis(),
            "request failed",
        ),
        400.. => tracing::warn!(
            target: "wf_server",
            method = %method,
            path = %path,
            status = response.status().as_u16(),
            duration_ms = start.elapsed().as_millis(),
            "request rejected",
        ),
        _ => tracing::debug!(
            target: "wf_server",
            method = %method,
            path = %path,
            status = response.status().as_u16(),
            duration_ms = start.elapsed().as_millis(),
            "request handled",
        ),
    }
    response
}

// ---------------------------------------------------------------------------
// CORS
// ---------------------------------------------------------------------------

/// Whether a request origin is permitted by the CORS policy. A missing
/// origin is never allowed; `*` permits any present origin. Trusted
/// built-ins cover local loopback and the hosted frontend so ticket and
/// socket upgrades behave without custom config.
pub(crate) fn origin_allowed(origin: Option<&str>, cors: &CorsConfig) -> bool {
    is_allowed_cors_origin(origin, cors)
}

/// Reference-compatible origin allowlist: loopback and hosted origins are
/// trusted in addition to the configured list.
pub fn is_allowed_cors_origin(origin: Option<&str>, cors: &CorsConfig) -> bool {
    let Some(origin) = origin else {
        return false;
    };
    if origin.starts_with("http://localhost:")
        || origin.starts_with("https://localhost:")
        || origin.starts_with("http://127.0.0.1:")
        || origin.starts_with("https://127.0.0.1:")
        || origin.starts_with("http://[::1]:")
        || origin.starts_with("https://[::1]:")
    {
        return true;
    }
    if origin.starts_with("oc://renderer") {
        return true;
    }
    if let Some(host) = origin_host(origin) {
        if host == "opencode.ai" || host.ends_with(".opencode.ai") {
            return true;
        }
    }
    cors.allowed_origins
        .iter()
        .any(|allowed| allowed == "*" || allowed == origin)
}

/// Whether a present origin may use the request host. Missing origins read
/// as same-origin; otherwise the origin host must match or be explicitly
/// trusted.
pub fn is_allowed_request_origin(
    origin: Option<&str>,
    host: Option<&str>,
    cors: &CorsConfig,
) -> bool {
    let Some(origin) = origin else {
        return true;
    };
    if let (Some(origin_host), Some(host)) = (origin_host(origin), host) {
        if origin_host.eq_ignore_ascii_case(host) {
            return true;
        }
    }
    is_allowed_cors_origin(Some(origin), cors)
}

fn origin_host(origin: &str) -> Option<String> {
    let without_scheme = origin.rsplit("://").next().unwrap_or(origin);
    let authority = without_scheme.split('/').next().unwrap_or(without_scheme);
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if authority.starts_with('[') {
        let end = authority.find(']')?;
        return Some(authority[1..end].to_ascii_lowercase());
    }
    let host = authority.split(':').next().unwrap_or(authority);
    if host.is_empty() {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

async fn cors_middleware(
    config: Arc<ServerMiddlewareConfig>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let cors = &config.cors;
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);

    let allowed = origin_allowed(origin.as_deref(), cors);

    if req.method() == Method::OPTIONS {
        let mut response = StatusCode::OK.into_response();
        apply_cors_headers(response.headers_mut(), cors, origin.as_deref(), allowed);
        return response;
    }

    let mut response = next.run(req).await;
    apply_cors_headers(response.headers_mut(), cors, origin.as_deref(), allowed);
    response
}

fn apply_cors_headers(
    headers: &mut HeaderMap,
    cors: &CorsConfig,
    origin: Option<&str>,
    allowed: bool,
) {
    if !allowed {
        return;
    }
    if let Some(origin) = origin {
        let value = if cors.allowed_origins.iter().any(|a| a == "*") {
            "*"
        } else {
            origin
        };
        if let Ok(value) = header::HeaderValue::from_str(value) {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
        }
    }
    let methods = cors.allowed_methods.join(",");
    let headers_list = cors.allowed_headers.join(",");
    if let Ok(value) = header::HeaderValue::from_str(&methods) {
        headers.insert(header::ACCESS_CONTROL_ALLOW_METHODS, value);
    }
    if let Ok(value) = header::HeaderValue::from_str(&headers_list) {
        headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, value);
    }
    // Rate-limit state is browser-readable so web clients can back off
    // before hitting 429.
    if let Ok(value) = header::HeaderValue::from_str(
        "x-ratelimit-limit,x-ratelimit-remaining,x-ratelimit-reset,retry-after",
    ) {
        headers.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, value);
    }
}

// ---------------------------------------------------------------------------
// Auth
// ---------------------------------------------------------------------------

async fn auth_middleware(
    config: Arc<ServerMiddlewareConfig>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let auth = &config.auth;
    if !auth.enabled {
        return next.run(req).await;
    }
    if is_excluded(req.uri().path(), &auth.excluded_paths) {
        return next.run(req).await;
    }
    // Stream handshakes that present a single-use ticket authenticate in
    // their own handler; the ticket is the credential, not the API key.
    // Pairing connect consumes its one-time code in its handler.
    if crate::api::ticket::is_auth_exempt_request(req.uri()) {
        return next.run(req).await;
    }

    if password_authorized(auth, req.headers()) {
        return next.run(req).await;
    }

    let key = req
        .headers()
        .get(&auth.header_name)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned)
        .or_else(|| {
            if auth.allow_query_param {
                query_param(req.uri(), &auth.query_param_name)
            } else {
                None
            }
        });

    match key {
        None => unauthorized_response(&req),
        Some(key) if !auth.api_keys.iter().any(|k| k == &key) => {
            crate::envelope::forbidden("Invalid API key.")
        }
        Some(_) => next.run(req).await,
    }
}

/// Password, Basic and session-cookie authorization. Enabled only when a
/// server password is configured; otherwise every request falls through to
/// API-key checks. Secrets never travel in the query string: only the
/// Authorization header and the HttpOnly session cookie are accepted.
pub(crate) fn password_authorized(auth: &AuthConfig, headers: &HeaderMap) -> bool {
    let Some(password) = auth.password.as_deref().filter(|value| !value.is_empty()) else {
        return false;
    };
    if let Some(authorization) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    {
        if let Some((username, secret)) = crate::auth_session::decode_basic(authorization) {
            if crate::auth_session::basic_authorized(&username, &secret, password) {
                return true;
            }
        }
    }
    let cookie_header = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    // Same-site pages on other ports still send the cookie, so only
    // same-origin requests may use it: the origin host must match the
    // request host verbatim.
    if let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
    {
        let origin_host = origin_host(origin);
        let host_without_port = host
            .map(|value| value.split(':').next().unwrap_or(value))
            .unwrap_or("");
        let same = origin_host
            .as_deref()
            .is_some_and(|value| value.eq_ignore_ascii_case(host_without_port));
        if !same {
            return false;
        }
    }
    let cookie_name = crate::auth_session::session_cookie_name(host);
    if let Some(token) = crate::auth_session::cookie_value(cookie_header, &cookie_name) {
        if crate::auth_session::verify_session(&token, password, wf_common::epoch_ms() as i64) {
            return true;
        }
    }
    false
}

/// Whether a socket upgrade (WebSocket/EventSource) may proceed for its
/// `Origin`. Missing origins read as same-origin; otherwise the origin
/// must match the request host or be explicitly trusted.
/// Socket-upgrade authentication shared by the realtime, PTY and
/// LSP websocket handlers: origin check, password session, then
/// the configured API key (header, or query parameter when the
/// auth config explicitly allows it). Single-use ticket
/// consumption stays with each handler because ticket scopes
/// differ per surface; callers run their ticket check first (or
/// between the password and key checks where ordering matters)
/// and delegate here for the remaining credential checks.
pub(crate) fn authenticate_socket_connection(
    auth: &AuthConfig,
    cors: &CorsConfig,
    request: &Request<Body>,
) -> Result<(), String> {
    if !auth.enabled {
        return Ok(());
    }
    if !socket_origin_allowed(request, cors) {
        return Err("Invalid request origin.".to_string());
    }
    if password_authorized(auth, request.headers()) {
        return Ok(());
    }
    let key = request
        .headers()
        .get(&auth.header_name)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned)
        .or_else(|| {
            if auth.allow_query_param {
                query_param(request.uri(), &auth.query_param_name)
            } else {
                None
            }
        });
    match key {
        None => Err(format!(
            "Authentication required. Provide API key via {} header.",
            auth.header_name
        )),
        Some(key) if !auth.api_keys.iter().any(|k| k == &key) => {
            Err("Invalid API key.".to_string())
        }
        Some(_) => Ok(()),
    }
}

pub(crate) fn socket_origin_allowed(request: &Request<Body>, cors: &CorsConfig) -> bool {
    let origin = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok());
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    is_allowed_request_origin(origin, host, cors)
}

fn unauthorized_response(req: &Request<Body>) -> Response {
    let fetch_mode = req
        .headers()
        .get("sec-fetch-mode")
        .and_then(|value| value.to_str().ok());
    if crate::auth_session::wants_challenge(fetch_mode) {
        return crate::envelope::unauthorized_with_challenge("Authentication required.");
    }
    crate::envelope::unauthorized("API key is required. Provide it via X-API-Key header.")
}

// ---------------------------------------------------------------------------
// Rate limit
// ---------------------------------------------------------------------------

struct RateLimitEntry {
    count: u64,
    reset_at_ms: u128,
}

#[derive(Default)]
struct RateLimitState {
    clients: HashMap<String, RateLimitEntry>,
}

async fn rate_limit_middleware(
    config: Arc<ServerMiddlewareConfig>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let rl = &config.rate_limit;
    if !rl.enabled {
        return next.run(req).await;
    }
    if is_excluded(req.uri().path(), &rl.excluded_paths) {
        return next.run(req).await;
    }

    let key = client_ip(req.headers()).to_string();
    let now_ms = wf_common::epoch_ms() as u128;

    let (remaining, reset_at, limited) = {
        let mut state = config
            .rate_limit_state()
            .lock()
            .expect("rate limit state poisoned");

        if state.clients.len() > 10_000 {
            state.clients.retain(|_, entry| entry.reset_at_ms > now_ms);
        }

        let entry = state.clients.entry(key).or_insert(RateLimitEntry {
            count: 0,
            reset_at_ms: now_ms + rl.window_ms as u128,
        });
        entry.count += 1;
        let remaining = rl.max_requests.saturating_sub(entry.count);
        let reset_at = entry.reset_at_ms;
        let limited = entry.count > rl.max_requests;
        (remaining, reset_at, limited)
    };

    if limited {
        return crate::envelope::rate_limited((reset_at.saturating_sub(now_ms) / 1000) as u64);
    }

    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    if let Ok(value) = header::HeaderValue::from_str(&rl.max_requests.to_string()) {
        headers.insert("x-ratelimit-limit", value);
    }
    if let Ok(value) = header::HeaderValue::from_str(&remaining.to_string()) {
        headers.insert("x-ratelimit-remaining", value);
    }
    if let Ok(value) = header::HeaderValue::from_str(&(reset_at / 1000).to_string()) {
        headers.insert("x-ratelimit-reset", value);
    }
    response
}

impl ServerMiddlewareConfig {
    fn rate_limit_state(&self) -> &'static Mutex<RateLimitState> {
        static STATE: OnceLock<Mutex<RateLimitState>> = OnceLock::new();
        STATE.get_or_init(|| Mutex::new(RateLimitState::default()))
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn is_excluded(path: &str, excluded: &[String]) -> bool {
    excluded
        .iter()
        .any(|e| path == e || path.starts_with(&format!("{e}/")))
}

fn client_ip(headers: &HeaderMap) -> &str {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
}

/// Extract the raw (percent-decoded) value of the first occurrence of `name`
/// in the request query string.
pub(crate) fn query_param(uri: &Uri, name: &str) -> Option<String> {
    let query = uri.query()?;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=')?;
        if key == name {
            return Some(percent_decode(value));
        }
    }
    None
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push(hi << 4 | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body as AxBody;
    use axum::routing::get;
    use tower::ServiceExt;

    fn test_router(config: ServerMiddlewareConfig) -> Router {
        apply(
            Router::new().route("/hello", get(|| async { "world" })),
            Arc::new(config),
        )
    }

    fn request(method: &str, uri: &str) -> axum::http::Request<AxBody> {
        Request::builder()
            .method(method)
            .uri(uri)
            .body(AxBody::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn default_config_does_not_guard() {
        let app = test_router(ServerMiddlewareConfig::default());
        let response = app.clone().oneshot(request("GET", "/hello")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn stream_ticket_request_bypasses_key_check() {
        let mut config = ServerMiddlewareConfig::default();
        config.auth.enabled = true;
        config.auth.api_keys = vec!["secret".to_string()];
        let app = apply(
            Router::new().route("/api/v1/events/stream", get(|| async { "ok" })),
            Arc::new(config),
        );

        // No key and no ticket: rejected by the auth middleware.
        let blocked = app
            .clone()
            .oneshot(request("GET", "/api/v1/events/stream"))
            .await
            .unwrap();
        assert_eq!(blocked.status(), StatusCode::UNAUTHORIZED);

        // A ticket param makes the middleware defer to the stream handler,
        // which performs the real ticket validation.
        let deferred = app
            .clone()
            .oneshot(request("GET", "/api/v1/events/stream?ticket=abc"))
            .await
            .unwrap();
        assert_eq!(deferred.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn auth_rejects_missing_and_invalid_keys() {
        let mut config = ServerMiddlewareConfig::default();
        config.auth.enabled = true;
        config.auth.api_keys = vec!["secret".to_string()];
        let app = test_router(config);

        let missing = app.clone().oneshot(request("GET", "/hello")).await.unwrap();
        assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);

        let bad = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/hello")
                    .header("x-api-key", "wrong")
                    .body(AxBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::FORBIDDEN);

        let ok = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/hello")
                    .header("x-api-key", "secret")
                    .body(AxBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);

        let query_blocked = app
            .clone()
            .oneshot(request("GET", "/hello?api_key=secret"))
            .await
            .unwrap();
        assert_eq!(query_blocked.status(), StatusCode::UNAUTHORIZED);

        let excluded = app
            .clone()
            .oneshot(request("GET", "/health"))
            .await
            .unwrap();
        assert_eq!(excluded.status(), StatusCode::NOT_FOUND, "auth skipped");
    }

    #[tokio::test]
    async fn rate_limit_returns_429_with_headers() {
        let mut config = ServerMiddlewareConfig::default();
        config.rate_limit.enabled = true;
        config.rate_limit.max_requests = 2;
        let app = test_router(config);

        let first = app.clone().oneshot(request("GET", "/hello")).await.unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        assert_eq!(first.headers().get("x-ratelimit-remaining").unwrap(), "1");

        let second = app.clone().oneshot(request("GET", "/hello")).await.unwrap();
        assert_eq!(second.status(), StatusCode::OK);

        let third = app.clone().oneshot(request("GET", "/hello")).await.unwrap();
        assert_eq!(third.status(), StatusCode::TOO_MANY_REQUESTS);

        let excluded = app.clone().oneshot(request("GET", "/")).await.unwrap();
        assert_eq!(
            excluded.status(),
            StatusCode::NOT_FOUND,
            "rate limit skipped"
        );
    }

    #[tokio::test]
    async fn cors_handles_preflight_and_origin_filtering() {
        let mut config = ServerMiddlewareConfig::default();
        config.cors.allowed_origins = vec!["http://allowed.test".to_string()];
        let app = test_router(config);

        let preflight = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("OPTIONS")
                    .uri("/hello")
                    .header("Origin", "http://allowed.test")
                    .body(AxBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(preflight.status(), StatusCode::OK);
        assert_eq!(
            preflight
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "http://allowed.test"
        );

        let denied = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/hello")
                    .header("Origin", "http://evil.test")
                    .body(AxBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(
            !denied
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            "foreign origin must not receive CORS headers"
        );
    }

    #[test]
    fn percent_decode_handles_encoded_keys() {
        assert_eq!(percent_decode("a%20b%2Bc"), "a b+c");
    }

    #[tokio::test]
    async fn realtime_paths_are_guarded_when_auth_enabled() {
        let mut config = ServerMiddlewareConfig::default();
        config.auth.enabled = true;
        config.auth.api_keys = vec!["secret".to_string()];
        config.auth.allow_query_param = true;
        let app = apply(
            Router::new().route("/api/v1/ws", get(|| async { "ws" })),
            Arc::new(config),
        );
        let denied = app
            .clone()
            .oneshot(request("GET", "/api/v1/ws"))
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);

        let allowed = app
            .clone()
            .oneshot(request("GET", "/api/v1/ws?api_key=secret"))
            .await
            .unwrap();
        assert_eq!(allowed.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn cors_allows_api_key_header_and_exposes_ratelimit() {
        let app = test_router(ServerMiddlewareConfig::default());
        let preflight = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("OPTIONS")
                    .uri("/hello")
                    .header("Origin", "http://allowed.test")
                    .body(AxBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let allow_headers = preflight
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert!(
            allow_headers.contains("x-api-key"),
            "browser header auth must pass preflight: {allow_headers}"
        );
        assert!(
            preflight
                .headers()
                .contains_key(header::ACCESS_CONTROL_EXPOSE_HEADERS),
            "ratelimit headers must be browser-readable"
        );
    }

    // --- shutdown guard ---

    #[test]
    fn new_workload_surface_is_pinned() {
        let post = |p: &str| is_new_workload(&Method::POST, p);
        let get = |p: &str| is_new_workload(&Method::GET, p);

        // launch points are refused
        assert!(post("/api/v1/agent-loops/abc/run"));
        assert!(post("/api/v1/agent-loops/abc/stream"));
        assert!(post("/api/v1/agent-loops/abc/dispatch"));
        assert!(post("/api/v1/workflows/wf/execute"));
        assert!(post("/api/v1/executions/e1/rerun"));
        assert!(post("/api/v1/chat"));
        // deployment submissions mutate the remote host and are long-running
        assert!(post("/api/v1/system/backends/prod/deploy"));
        assert!(post("/api/v1/system/backends/prod/deploy/jobs"));
        // new SSE / websocket subscriptions are refused
        assert!(get("/api/v1/events/stream"));
        assert!(get("/api/v1/agent-loops/abc/attach"));
        assert!(get("/ws"));
        assert!(get("/api/v1/events/stream?ticket=abc"));

        // reads pass
        assert!(!get("/api/v1/agent-loops/abc/summary"));
        assert!(!get("/api/v1/server/status"));
        assert!(!get("/health"));
        // in-flight control still passes (needed to converge)
        assert!(!post("/api/v1/agent-loops/abc/cancel"));
        assert!(!post("/api/v1/agent-loops/abc/pause"));
        assert!(!post("/api/v1/executions/e1/cancel"));
        // deploy reads and cancellation stay available during the drain
        assert!(!post("/api/v1/system/backends/prod/deploy/plan"));
        assert!(!post("/api/v1/system/backends/prod/deploy/probe"));
        assert!(!post("/api/v1/system/backends/prod/deploy/jobs/j1/cancel"));
        // ticket exchange is a handshake prerequisite, not a launch
        assert!(!post("/api/v1/events/stream-ticket"));
    }

    #[tokio::test]
    async fn shutdown_guard_refuses_new_work_but_allows_reads() {
        let _lock = crate::PROCESS_STATE_TEST_LOCK.lock().await;
        crate::api::system::server::reset_server_stopping_for_test();
        struct Probe;
        impl Probe {
            async fn guarded(req: Request<AxBody>, next: Next) -> axum::response::Response {
                shutdown_guard_middleware(req, next).await
            }
        }
        let app = Router::new()
            .route(
                "/api/v1/agent-loops/abc/run",
                axum::routing::post(|| async { "ran" }),
            )
            .route("/api/v1/agent-loops/abc/summary", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn(Probe::guarded));

        // Before stopping: both pass.
        assert_eq!(
            app.clone()
                .oneshot(request("POST", "/api/v1/agent-loops/abc/run"))
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        crate::api::system::server::mark_server_stopping();
        let rejected = app
            .clone()
            .oneshot(request("POST", "/api/v1/agent-loops/abc/run"))
            .await
            .unwrap();
        assert_eq!(rejected.status(), StatusCode::SERVICE_UNAVAILABLE);
        let allowed = app
            .clone()
            .oneshot(request("GET", "/api/v1/agent-loops/abc/summary"))
            .await
            .unwrap();
        assert_eq!(allowed.status(), StatusCode::OK);

        crate::api::system::server::reset_server_stopping_for_test();
    }
}
