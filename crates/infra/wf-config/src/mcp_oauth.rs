//! MCP OAuth 2.1 (Authorization Code + PKCE) configuration, token storage and
//! header injection.
//!
//! The MCP client itself only understands static HTTP headers. This module
//! stays outside that client: it stores one OAuth client configuration per
//! MCP server (`mcp-oauth.json`), keeps the resulting access/refresh tokens
//! in a separate 0600 token store, and injects the current access token as an
//! `Authorization: Bearer ...` header into a clone of the merged MCP settings
//! before the runtime connects.
//!
//! Network flows (authorization URL, code exchange, refresh) are exposed for
//! the CLI login command and the runtime bootstrap refresh path. PKCE
//! generation and token request encoding are reused from `llm-suite-auth`'s
//! provider-agnostic OAuth primitives.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use wf_types::tool::mcp_connection::{McpServerConfig, McpSettings};

use crate::error::{ConfigError, ConfigResult};
use crate::layout;

/// Global settings file: `{settings_dir}/mcp-oauth.json`.
pub const DEFAULT_MCP_OAUTH_SETTINGS_FILE: &str = "mcp-oauth.json";
/// Project settings file name under `.wf/`: `.wf/mcp-oauth.json`.
pub const PROJECT_MCP_OAUTH_SETTINGS_FILE: &str = "mcp-oauth.json";
/// Token store file name. Lives in the settings directory, or under
/// `.wf/meta/` (machine-local, git-ignored) when no settings directory is
/// configured.
pub const DEFAULT_MCP_OAUTH_TOKEN_STORE_FILE: &str = "mcp-oauth-tokens.json";
/// Default loopback redirect URI. Port `0` asks the OS for an ephemeral port
/// at bind time and the effective URI carries the allocated port.
pub const DEFAULT_REDIRECT_URI: &str = "http://127.0.0.1:0/callback";
/// Default early-refresh leeway: tokens within this window are treated as
/// expired so a refresh happens before the next request.
pub const DEFAULT_TOKEN_LEEWAY_MS: i64 = 60_000;
/// Timeout applied to OAuth token requests made by the built-in HTTP client.
pub const DEFAULT_TOKEN_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Global OAuth settings path: `{settings_dir}/mcp-oauth.json`.
pub fn get_global_mcp_oauth_settings_path(settings_dir: &Path) -> PathBuf {
    settings_dir.join(DEFAULT_MCP_OAUTH_SETTINGS_FILE)
}

/// Project-level OAuth settings path: `{project_root}/.wf/mcp-oauth.json`.
pub fn get_project_mcp_oauth_settings_path(project_root: &Path) -> PathBuf {
    project_root
        .join(layout::PROJECT_WF_DIR)
        .join(PROJECT_MCP_OAUTH_SETTINGS_FILE)
}

/// Token store path for the given config layers: settings directory first,
/// otherwise the project's `.wf/meta/` directory. Returns `None` when neither
/// layer exists.
pub fn get_token_store_path(
    settings_dir: Option<&Path>,
    project_root: Option<&Path>,
) -> Option<PathBuf> {
    settings_dir
        .map(get_global_mcp_oauth_settings_path_dir)
        .or_else(|| {
            project_root.map(|root| {
                root.join(layout::PROJECT_WF_DIR)
                    .join(layout::META_DIR)
                    .join(DEFAULT_MCP_OAUTH_TOKEN_STORE_FILE)
            })
        })
}

fn get_global_mcp_oauth_settings_path_dir(settings_dir: &Path) -> PathBuf {
    settings_dir.join(DEFAULT_MCP_OAUTH_TOKEN_STORE_FILE)
}

/// Per-server OAuth client configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpOAuthServerConfig {
    /// OAuth 2.1 authorization endpoint (RFC 6749 §3.1). HTTPS required;
    /// loopback HTTP is allowed for local test servers.
    pub authorization_endpoint: String,
    /// Token endpoint (RFC 6749 §3.2).
    pub token_endpoint: String,
    /// Public client identifier (PKCE makes a client secret optional).
    pub client_id: String,
    /// Confidential client secret when the provider requires one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// Requested scopes; joined with spaces in the authorization and refresh
    /// requests.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    /// Loopback redirect URI. Absent uses [`DEFAULT_REDIRECT_URI`]; port `0`
    /// lets the OS choose the callback port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_uri: Option<String>,
    /// RFC 8707 resource indicator (typically the MCP server URL).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    /// Token endpoint client authentication: `none` (default, public client),
    /// `client_secret_post`, or `client_secret_basic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_endpoint_auth_method: Option<String>,
}

impl McpOAuthServerConfig {
    /// Effective redirect URI for this server.
    pub fn effective_redirect_uri(&self) -> String {
        self.redirect_uri
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| DEFAULT_REDIRECT_URI.to_string())
    }

    /// Space-joined scope string, when any scope is configured.
    pub fn scope_string(&self) -> Option<String> {
        let scopes: Vec<&str> = self
            .scopes
            .iter()
            .map(|scope| scope.trim())
            .filter(|scope| !scope.is_empty())
            .collect();
        if scopes.is_empty() {
            None
        } else {
            Some(scopes.join(" "))
        }
    }

    fn uses_client_secret_basic(&self) -> bool {
        self.client_secret.is_some()
            && matches!(
                self.token_endpoint_auth_method.as_deref(),
                Some(method) if method.eq_ignore_ascii_case("client_secret_basic")
            )
    }

    fn client_secret_for_post(&self) -> Option<&str> {
        if self.uses_client_secret_basic() {
            return None;
        }
        self.client_secret.as_deref()
    }
}

/// `mcp-oauth.json` schema.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpOAuthSettings {
    /// Server name (matching an entry in `McpSettings.mcp_servers`) mapped
    /// to its OAuth client configuration.
    pub servers: BTreeMap<String, McpOAuthServerConfig>,
}

impl McpOAuthSettings {
    /// Whether OAuth is configured for `server_name`.
    pub fn contains_server(&self, server_name: &str) -> bool {
        self.servers.contains_key(server_name)
    }
}

/// Validate one server's OAuth configuration.
pub fn validate_mcp_oauth_server(
    server_name: &str,
    server: &McpOAuthServerConfig,
) -> ConfigResult<()> {
    if server_name.trim().is_empty() {
        return Err(ConfigError::Validation(
            "mcp oauth server name must not be empty".to_string(),
        ));
    }
    if server.client_id.trim().is_empty() {
        return Err(ConfigError::Validation(format!(
            "mcp oauth server '{server_name}': client_id must not be empty"
        )));
    }
    validate_endpoint(
        server_name,
        "authorization_endpoint",
        &server.authorization_endpoint,
    )?;
    validate_endpoint(server_name, "token_endpoint", &server.token_endpoint)?;
    if let Some(redirect_uri) = server.redirect_uri.as_deref() {
        let url = url::Url::parse(redirect_uri).map_err(|e| {
            ConfigError::Validation(format!(
                "mcp oauth server '{server_name}': redirect_uri is not a valid URL: {e}"
            ))
        })?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(ConfigError::Validation(format!(
                "mcp oauth server '{server_name}': redirect_uri must use http or https"
            )));
        }
    }
    if let Some(method) = server.token_endpoint_auth_method.as_deref() {
        let normalized = method.trim().to_ascii_lowercase();
        if !matches!(
            normalized.as_str(),
            "none" | "client_secret_post" | "client_secret_basic"
        ) {
            return Err(ConfigError::Validation(format!(
                "mcp oauth server '{server_name}': unsupported token_endpoint_auth_method '{method}' (allowed: none, client_secret_post, client_secret_basic)"
            )));
        }
    }
    Ok(())
}

fn validate_endpoint(server_name: &str, field: &str, value: &str) -> ConfigResult<()> {
    let url = url::Url::parse(value).map_err(|e| {
        ConfigError::Validation(format!(
            "mcp oauth server '{server_name}': {field} is not a valid URL: {e}"
        ))
    })?;
    let loopback = matches!(
        url.host_str(),
        Some("localhost") | Some("127.0.0.1") | Some("::1") | Some("[::1]")
    );
    match url.scheme() {
        "https" => Ok(()),
        "http" if loopback => Ok(()),
        "http" => Err(ConfigError::Validation(format!(
            "mcp oauth server '{server_name}': {field} must use https (http is allowed only for loopback hosts)"
        ))),
        other => Err(ConfigError::Validation(format!(
            "mcp oauth server '{server_name}': {field} uses unsupported scheme '{other}'"
        ))),
    }
}

/// Load one `mcp-oauth.json` file.
pub fn load_mcp_oauth_settings(file_path: &Path) -> ConfigResult<McpOAuthSettings> {
    if !file_path.exists() {
        return Err(ConfigError::NotFound(format!(
            "MCP OAuth settings file not found: {}",
            file_path.display()
        )));
    }
    let content = std::fs::read_to_string(file_path)?;
    let settings: McpOAuthSettings = serde_json::from_str(&content).map_err(|e| {
        ConfigError::Parse(format!(
            "invalid MCP OAuth settings {}: {e}",
            file_path.display()
        ))
    })?;
    for (name, server) in &settings.servers {
        validate_mcp_oauth_server(name, server)?;
    }
    Ok(settings)
}

fn load_mcp_oauth_settings_warn(file_path: &Path) -> Option<McpOAuthSettings> {
    match load_mcp_oauth_settings(file_path) {
        Ok(settings) => Some(settings),
        Err(e) => {
            if file_path.exists() {
                tracing::warn!(error = %e, "ignoring invalid MCP OAuth settings file");
            }
            None
        }
    }
}

/// Load and merge OAuth settings: project `.wf/mcp-oauth.json` overrides the
/// settings directory's `mcp-oauth.json` per server. Missing files are
/// skipped; an existing invalid file produces a warning and is skipped.
pub fn load_and_merge_mcp_oauth_settings(
    settings_dir: Option<&Path>,
    project_root: Option<&Path>,
) -> McpOAuthSettings {
    let mut merged: BTreeMap<String, McpOAuthServerConfig> = settings_dir
        .and_then(|dir| load_mcp_oauth_settings_warn(&get_global_mcp_oauth_settings_path(dir)))
        .map(|settings| settings.servers)
        .unwrap_or_default();
    if let Some(root) = project_root {
        if let Some(settings) =
            load_mcp_oauth_settings_warn(&get_project_mcp_oauth_settings_path(root))
        {
            for (name, config) in settings.servers {
                merged.insert(name, config);
            }
        }
    }
    McpOAuthSettings { servers: merged }
}

/// A stored access token plus the metadata needed to refresh it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpOAuthToken {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_type: Option<String>,
    /// Absolute expiry as Unix epoch milliseconds. `None` means the provider
    /// did not report `expires_in` and the token is used until rejected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl McpOAuthToken {
    /// Whether the token is expired or within `leeway_ms` of expiry.
    pub fn is_expired(&self, now_ms: i64, leeway_ms: i64) -> bool {
        self.expires_at_ms
            .is_some_and(|expires_at| expires_at.saturating_sub(leeway_ms) <= now_ms)
    }

    /// Header value for the `Authorization` request header.
    pub fn authorization_header(&self) -> String {
        let scheme = self
            .token_type
            .as_deref()
            .map(str::trim)
            .filter(|scheme| !scheme.is_empty())
            .unwrap_or("Bearer");
        let scheme = if scheme.eq_ignore_ascii_case("bearer") {
            "Bearer".to_string()
        } else {
            scheme.to_string()
        };
        format!("{scheme} {}", self.access_token)
    }
}

/// Token store JSON schema: `{ "tokens": { "<server>": { ... } } }`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpOAuthTokenStore {
    pub tokens: BTreeMap<String, McpOAuthToken>,
}

/// Load the token store; a missing file is an empty store. Invalid JSON or
/// invalid permissions are errors so a corrupt store is never silently
/// treated as logged out.
pub fn load_token_store(path: &Path) -> ConfigResult<McpOAuthTokenStore> {
    if !path.exists() {
        return Ok(McpOAuthTokenStore::default());
    }
    let content = std::fs::read_to_string(path)?;
    serde_json::from_str(&content).map_err(|e| {
        ConfigError::Parse(format!(
            "invalid MCP OAuth token store {}: {e}",
            path.display()
        ))
    })
}

/// Write the token store atomically and restrict permissions to the owner
/// (`0600` on Unix). The file holds bearer tokens and refresh tokens.
pub fn save_token_store(path: &Path, store: &McpOAuthTokenStore) -> ConfigResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let content = serde_json::to_string_pretty(store)?;
    wf_common::fs::write_atomic_sync(path, content.as_bytes())?;
    restrict_token_file_permissions(path)?;
    Ok(())
}

#[cfg(unix)]
fn restrict_token_file_permissions(path: &Path) -> ConfigResult<()> {
    use std::os::unix::fs::PermissionsExt;
    let permissions = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(path, permissions)?;
    Ok(())
}

#[cfg(not(unix))]
fn restrict_token_file_permissions(_path: &Path) -> ConfigResult<()> {
    Ok(())
}

/// Outcome of injecting stored tokens into MCP settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpOAuthInjectionReport {
    /// Servers whose `Authorization` header was set from a usable token.
    pub injected: Vec<String>,
    /// Servers whose stored token exists but is expired (never injected).
    pub expired: Vec<String>,
    /// Servers configured for OAuth with no stored token.
    pub missing: Vec<String>,
}

/// Inject `Authorization` headers for OAuth-configured streamable-http
/// servers whose stored token is not expired. Pure: no IO, no clock reads.
/// Servers without OAuth config, non-HTTP servers, expired tokens and
/// missing tokens are left untouched and reported.
pub fn inject_oauth_headers(
    settings: &mut McpSettings,
    oauth: &McpOAuthSettings,
    store: &McpOAuthTokenStore,
    now_ms: i64,
    leeway_ms: i64,
) -> McpOAuthInjectionReport {
    let mut report = McpOAuthInjectionReport::default();
    for (name, server_config) in settings.mcp_servers.iter_mut() {
        if !oauth.contains_server(name) {
            continue;
        }
        let McpServerConfig::StreamableHttp(http) = server_config else {
            continue;
        };
        match store.tokens.get(name) {
            Some(token) if !token.is_expired(now_ms, leeway_ms) => {
                let headers = http.headers.get_or_insert_with(Default::default);
                headers.insert(
                    "Authorization".to_string(),
                    serde_json::Value::String(token.authorization_header()),
                );
                report.injected.push(name.clone());
            }
            Some(_) => report.expired.push(name.clone()),
            None => report.missing.push(name.clone()),
        }
    }
    report.injected.sort();
    report.expired.sort();
    report.missing.sort();
    report
}

/// Build the authorization URL for the Authorization Code + PKCE flow.
/// Includes the RFC 8707 `resource` parameter when the server config sets
/// one; `scope` is included only when scopes are configured.
pub fn build_authorize_url(
    server: &McpOAuthServerConfig,
    redirect_uri: &str,
    state: &str,
    code_challenge: &str,
) -> ConfigResult<String> {
    let mut url = url::Url::parse(&server.authorization_endpoint).map_err(|e| {
        ConfigError::Validation(format!(
            "mcp oauth authorization_endpoint is not a valid URL: {e}"
        ))
    })?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("response_type", "code");
        query.append_pair("client_id", &server.client_id);
        query.append_pair("redirect_uri", redirect_uri);
        query.append_pair("code_challenge", code_challenge);
        query.append_pair("code_challenge_method", "S256");
        query.append_pair("state", state);
        if let Some(scope) = server.scope_string() {
            query.append_pair("scope", &scope);
        }
        if let Some(resource) = server.resource.as_deref() {
            if !resource.trim().is_empty() {
                query.append_pair("resource", resource);
            }
        }
    }
    Ok(url.to_string())
}

fn token_pairs(
    server: &McpOAuthServerConfig,
    mut pairs: Vec<(String, String)>,
) -> Vec<(String, String)> {
    if let Some(secret) = server.client_secret_for_post() {
        pairs.push(("client_secret".to_string(), secret.to_string()));
    }
    if !server.uses_client_secret_basic() {
        pairs.push(("client_id".to_string(), server.client_id.clone()));
    }
    pairs
}

async fn send_token_request(
    client: &reqwest::Client,
    server_name: &str,
    server: &McpOAuthServerConfig,
    pairs: Vec<(String, String)>,
    now_ms: i64,
    previous_refresh_token: Option<&str>,
) -> ConfigResult<McpOAuthToken> {
    let pairs = token_pairs(server, pairs);
    let pair_refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    let mut request = llm_auth::oauth::token_request(
        client,
        &server.token_endpoint,
        llm_auth::oauth::TokenRequestContentType::Form,
        &pair_refs,
    );
    if server.uses_client_secret_basic() {
        request = request.basic_auth(&server.client_id, server.client_secret.as_deref());
    }
    let response = request.send().await.map_err(|e| {
        ConfigError::Internal(format!(
            "MCP OAuth token request for '{server_name}' failed: {e}"
        ))
    })?;
    let status = response.status();
    let body = response.text().await.map_err(|e| {
        ConfigError::Internal(format!(
            "MCP OAuth token response for '{server_name}' could not be read: {e}"
        ))
    })?;
    if !status.is_success() {
        return Err(ConfigError::Internal(format!(
            "MCP OAuth token endpoint for '{server_name}' returned HTTP {}: {}",
            status.as_u16(),
            truncate_body(&body)
        )));
    }
    let token: llm_auth::oauth::TokenResponse = serde_json::from_str(&body).map_err(|e| {
        ConfigError::Parse(format!(
            "invalid MCP OAuth token response for '{server_name}': {e}"
        ))
    })?;
    if let Some(error) = token.error {
        let description = token
            .error_description
            .unwrap_or_else(|| "no description".to_string());
        return Err(ConfigError::Internal(format!(
            "MCP OAuth token endpoint error for '{server_name}': {error} ({description})"
        )));
    }
    let access_token = token.access_token.ok_or_else(|| {
        ConfigError::Parse(format!(
            "MCP OAuth token response for '{server_name}' is missing access_token"
        ))
    })?;
    let refresh_token = token
        .refresh_token
        .filter(|value| !value.is_empty())
        .or_else(|| previous_refresh_token.map(str::to_string));
    let expires_at_ms = token
        .expires_in
        .map(|seconds| now_ms.saturating_add(seconds.saturating_mul(1000)));
    Ok(McpOAuthToken {
        access_token,
        refresh_token,
        token_type: token.token_type,
        expires_at_ms,
        scope: token.scope,
    })
}

fn truncate_body(body: &str) -> String {
    const MAX_CHARS: usize = 300;
    let mut truncated: String = body.chars().take(MAX_CHARS).collect();
    if body.chars().count() > MAX_CHARS {
        truncated.push_str("...");
    }
    truncated
}

/// Exchange an authorization code for tokens (PKCE `code_verifier`).
pub async fn exchange_authorization_code(
    client: &reqwest::Client,
    server_name: &str,
    server: &McpOAuthServerConfig,
    code: &str,
    code_verifier: &str,
    redirect_uri: &str,
    now_ms: i64,
) -> ConfigResult<McpOAuthToken> {
    let mut pairs = vec![
        ("grant_type".to_string(), "authorization_code".to_string()),
        ("code".to_string(), code.to_string()),
        ("redirect_uri".to_string(), redirect_uri.to_string()),
        ("code_verifier".to_string(), code_verifier.to_string()),
    ];
    if let Some(resource) = server.resource.as_deref() {
        if !resource.trim().is_empty() {
            pairs.push(("resource".to_string(), resource.to_string()));
        }
    }
    send_token_request(client, server_name, server, pairs, now_ms, None).await
}

/// Refresh an access token with the stored `refresh_token`. Keeps the
/// existing refresh token when the provider does not rotate it.
pub async fn refresh_access_token(
    client: &reqwest::Client,
    server_name: &str,
    server: &McpOAuthServerConfig,
    refresh_token: &str,
    now_ms: i64,
) -> ConfigResult<McpOAuthToken> {
    let mut pairs = vec![
        ("grant_type".to_string(), "refresh_token".to_string()),
        ("refresh_token".to_string(), refresh_token.to_string()),
    ];
    if let Some(scope) = server.scope_string() {
        pairs.push(("scope".to_string(), scope));
    }
    if let Some(resource) = server.resource.as_deref() {
        if !resource.trim().is_empty() {
            pairs.push(("resource".to_string(), resource.to_string()));
        }
    }
    send_token_request(
        client,
        server_name,
        server,
        pairs,
        now_ms,
        Some(refresh_token),
    )
    .await
}

/// Result of refreshing expired tokens before injection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpOAuthRefreshOutcome {
    /// Servers whose token was refreshed and written into the store.
    pub refreshed: Vec<String>,
    /// Servers whose refresh failed: `(server, error)`.
    pub failed: Vec<(String, String)>,
}

/// Build the HTTP client used for OAuth token requests at bootstrap.
pub fn default_oauth_http_client() -> ConfigResult<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(DEFAULT_TOKEN_REQUEST_TIMEOUT)
        .build()
        .map_err(|e| ConfigError::Internal(format!("failed to build OAuth HTTP client: {e}")))
}

/// Refresh every expired stored token that has a `refresh_token`, using the
/// supplied HTTP client. Tokens that are still valid, missing, or expired
/// without a refresh token are left untouched; per-server failures are
/// returned instead of aborting the remaining servers.
pub async fn refresh_expired_tokens_with_client(
    client: &reqwest::Client,
    oauth: &McpOAuthSettings,
    store: &mut McpOAuthTokenStore,
    now_ms: i64,
    leeway_ms: i64,
) -> McpOAuthRefreshOutcome {
    let mut outcome = McpOAuthRefreshOutcome::default();
    for (server_name, server) in &oauth.servers {
        let Some(existing) = store.tokens.get(server_name) else {
            continue;
        };
        if !existing.is_expired(now_ms, leeway_ms) {
            continue;
        }
        let Some(refresh_token) = existing
            .refresh_token
            .as_deref()
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        match refresh_access_token(client, server_name, server, refresh_token, now_ms).await {
            Ok(token) => {
                store.tokens.insert(server_name.clone(), token);
                outcome.refreshed.push(server_name.clone());
            }
            Err(e) => outcome.failed.push((server_name.clone(), e.to_string())),
        }
    }
    outcome.refreshed.sort();
    outcome.failed.sort();
    outcome
}

/// Refresh expired tokens using the built-in HTTP client.
pub async fn refresh_expired_tokens(
    oauth: &McpOAuthSettings,
    store: &mut McpOAuthTokenStore,
    now_ms: i64,
    leeway_ms: i64,
) -> McpOAuthRefreshOutcome {
    match default_oauth_http_client() {
        Ok(client) => {
            refresh_expired_tokens_with_client(&client, oauth, store, now_ms, leeway_ms).await
        }
        Err(e) => McpOAuthRefreshOutcome {
            refreshed: Vec::new(),
            failed: vec![("*".to_string(), e.to_string())],
        },
    }
}

/// A bound loopback callback listener plus the effective redirect URI that
/// carries the actually allocated port.
pub struct LoopbackCallback {
    pub listener: tokio::net::TcpListener,
    pub redirect_uri: String,
}

/// Bind the loopback callback port described by `redirect_uri`. The URI must
/// point at a loopback host; port `0` requests an ephemeral port and the
/// returned `redirect_uri` reflects the bound port.
pub async fn bind_loopback_callback(redirect_uri: &str) -> ConfigResult<LoopbackCallback> {
    let url = url::Url::parse(redirect_uri)
        .map_err(|e| ConfigError::Validation(format!("invalid MCP OAuth redirect_uri: {e}")))?;
    if url.scheme() != "http" {
        return Err(ConfigError::Validation(
            "MCP OAuth loopback redirect_uri must use http".to_string(),
        ));
    }
    let host = url.host_str().unwrap_or("127.0.0.1");
    let bind_host = match host {
        "localhost" => "127.0.0.1".to_string(),
        other => other.trim_matches(['[', ']']).to_string(),
    };
    if !matches!(bind_host.as_str(), "127.0.0.1" | "::1") {
        return Err(ConfigError::Validation(format!(
            "MCP OAuth loopback redirect_uri must target 127.0.0.1, ::1 or localhost, got '{host}'"
        )));
    }
    let port = url.port().unwrap_or(0);
    let listener = tokio::net::TcpListener::bind((bind_host.as_str(), port))
        .await
        .map_err(|e| {
            ConfigError::Internal(format!(
                "failed to bind MCP OAuth loopback callback on {bind_host}:{port}: {e}"
            ))
        })?;
    let actual_port = listener
        .local_addr()
        .map_err(|e| ConfigError::Internal(format!("loopback listener has no address: {e}")))?
        .port();
    let mut effective = url.clone();
    let _ = effective.set_port(Some(actual_port));
    Ok(LoopbackCallback {
        listener,
        redirect_uri: effective.to_string(),
    })
}

/// Wait for one browser callback on the loopback listener and return the
/// authorization code. Validates the `state` parameter and reports provider
/// `error` responses; every other request (for example `/favicon.ico`) is
/// answered with 404 and ignored until the timeout elapses.
pub async fn wait_loopback_callback(
    listener: tokio::net::TcpListener,
    expected_state: &str,
    timeout: Duration,
) -> ConfigResult<String> {
    let deadline = tokio::time::Instant::now() + timeout;
    use tokio::io::AsyncReadExt;
    loop {
        let (mut stream, _) = tokio::time::timeout_at(deadline, listener.accept())
            .await
            .map_err(|_| {
                ConfigError::Internal(
                    "timed out waiting for the MCP OAuth loopback callback".to_string(),
                )
            })?
            .map_err(|e| ConfigError::Internal(format!("loopback callback accept failed: {e}")))?;
        let mut buffer = vec![0u8; 16 * 1024];
        let read = tokio::time::timeout_at(deadline, stream.read(&mut buffer))
            .await
            .map_err(|_| {
                ConfigError::Internal("timed out reading the MCP OAuth callback".to_string())
            })?
            .map_err(|e| ConfigError::Internal(format!("loopback callback read failed: {e}")))?;
        let request = String::from_utf8_lossy(&buffer[..read]);
        let request_line = request.lines().next().unwrap_or_default();
        let mut parts = request_line.split_whitespace();
        let _method = parts.next().unwrap_or_default();
        let target = parts.next().unwrap_or_default();
        let Some(query) = target.split_once('?').map(|(_, query)| query) else {
            write_callback_response(&mut stream, 404, "Not found").await;
            continue;
        };
        let mut code: Option<String> = None;
        let mut state: Option<String> = None;
        let mut error: Option<String> = None;
        let mut error_description: Option<String> = None;
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            match key.as_ref() {
                "code" => code = Some(value.into_owned()),
                "state" => state = Some(value.into_owned()),
                "error" => error = Some(value.into_owned()),
                "error_description" => error_description = Some(value.into_owned()),
                _ => {}
            }
        }
        if let Some(error) = error {
            write_callback_response(&mut stream, 400, "Authorization failed").await;
            return Err(ConfigError::Internal(format!(
                "MCP OAuth provider returned error '{error}'{}",
                error_description
                    .map(|description| format!(": {description}"))
                    .unwrap_or_default()
            )));
        }
        let Some(code) = code.filter(|value| !value.is_empty()) else {
            write_callback_response(&mut stream, 400, "Missing code").await;
            continue;
        };
        if state.as_deref() != Some(expected_state) {
            write_callback_response(&mut stream, 400, "State mismatch").await;
            return Err(ConfigError::Validation(
                "MCP OAuth callback state does not match the authorization request".to_string(),
            ));
        }
        write_callback_response(
            &mut stream,
            200,
            "Authorization complete. You can close this window.",
        )
        .await;
        return Ok(code);
    }
}

async fn write_callback_response(stream: &mut tokio::net::TcpStream, status: u16, message: &str) {
    use tokio::io::AsyncWriteExt;
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        _ => "Not Found",
    };
    let body = format!(
        "<!doctype html><html><body><p>{}</p></body></html>",
        message
    );
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// Generate a fresh PKCE verifier/challenge pair (`S256`) using the shared
/// `llm-suite-auth` primitive.
pub fn new_pkce_pair() -> (String, String) {
    let challenge = llm_auth::oauth::pkce::new_challenge();
    (challenge.verifier, challenge.challenge)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    use wf_types::tool::mcp_connection::{McpServerConfigBase, McpStreamableHttpConfig};

    fn now_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    fn empty_base() -> McpServerConfigBase {
        McpServerConfigBase {
            disabled: None,
            timeout: None,
            always_allow: None,
            disabled_tools: None,
            lifecycle: None,
            idle_timeout: None,
            health_check_interval: None,
            expected_catalog_fingerprint: None,
        }
    }

    fn http_server(url: &str, headers: Option<Vec<(&str, &str)>>) -> McpServerConfig {
        McpServerConfig::StreamableHttp(McpStreamableHttpConfig {
            base: empty_base(),
            url: url.to_string(),
            headers: headers.map(|entries| {
                entries
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), serde_json::Value::String(v.to_string())))
                    .collect()
            }),
            proxy: None,
            no_proxy: None,
        })
    }

    fn server_config() -> McpOAuthServerConfig {
        McpOAuthServerConfig {
            authorization_endpoint: "https://auth.example.com/authorize".to_string(),
            token_endpoint: "https://auth.example.com/token".to_string(),
            client_id: "mcp-client".to_string(),
            client_secret: None,
            scopes: vec!["read".to_string(), "write".to_string()],
            redirect_uri: Some("http://127.0.0.1:0/callback".to_string()),
            resource: Some("https://mcp.example.com/mcp".to_string()),
            token_endpoint_auth_method: None,
        }
    }

    #[test]
    fn parses_settings_and_rejects_insecure_or_invalid_endpoints() {
        let raw = r#"{
            "servers": {
                "github": {
                    "authorization_endpoint": "https://github.com/login/oauth/authorize",
                    "token_endpoint": "https://github.com/login/oauth/access_token",
                    "client_id": "cid",
                    "scopes": ["repo"],
                    "resource": "https://api.githubcopilot.com/mcp/"
                }
            }
        }"#;
        let settings: McpOAuthSettings = serde_json::from_str(raw).unwrap();
        assert!(settings.contains_server("github"));
        validate_mcp_oauth_server("github", &settings.servers["github"]).unwrap();

        let mut invalid = server_config();
        invalid.authorization_endpoint = "http://auth.example.com/authorize".to_string();
        assert!(validate_mcp_oauth_server("bad", &invalid).is_err());

        let mut loopback_http = server_config();
        loopback_http.authorization_endpoint = "http://127.0.0.1:9000/authorize".to_string();
        loopback_http.token_endpoint = "http://localhost:9000/token".to_string();
        validate_mcp_oauth_server("local", &loopback_http).unwrap();

        let mut bad_method = server_config();
        bad_method.token_endpoint_auth_method = Some("private_key_jwt".to_string());
        assert!(validate_mcp_oauth_server("bad", &bad_method).is_err());
    }

    #[test]
    fn token_expiry_leeway_and_header_normalization() {
        let token = McpOAuthToken {
            access_token: "abc".to_string(),
            refresh_token: Some("ref".to_string()),
            token_type: Some("bearer".to_string()),
            expires_at_ms: Some(1_000_000),
            scope: None,
        };
        assert!(!token.is_expired(900_000, 60_000));
        assert!(token.is_expired(940_000, 60_000));
        assert!(token.is_expired(1_000_000, 0));
        assert_eq!(token.authorization_header(), "Bearer abc");

        let no_expiry = McpOAuthToken {
            expires_at_ms: None,
            token_type: None,
            ..token.clone()
        };
        assert!(!no_expiry.is_expired(i64::MAX / 2, 60_000));
        assert_eq!(no_expiry.authorization_header(), "Bearer abc");
    }

    #[test]
    fn injects_header_only_for_valid_oauth_http_servers() {
        let mut settings = McpSettings {
            mcp_servers: std::collections::HashMap::from([
                (
                    "linear".to_string(),
                    http_server("https://mcp.linear.app/mcp", Some(vec![("X-Trace", "1")])),
                ),
                (
                    "expired-one".to_string(),
                    http_server("https://expired.example.com/mcp", None),
                ),
                (
                    "plain".to_string(),
                    http_server("https://plain.example.com/mcp", None),
                ),
                (
                    "missing-one".to_string(),
                    http_server("https://missing.example.com/mcp", None),
                ),
                (
                    "stdio-one".to_string(),
                    McpServerConfig::Stdio(wf_types::tool::mcp_connection::McpStdioConfig {
                        base: empty_base(),
                        command: "node".to_string(),
                        args: None,
                        cwd: None,
                        env: None,
                    }),
                ),
            ]),
        };
        let oauth = McpOAuthSettings {
            servers: BTreeMap::from([
                ("linear".to_string(), server_config()),
                ("expired-one".to_string(), server_config()),
                ("missing-one".to_string(), server_config()),
                ("stdio-one".to_string(), server_config()),
            ]),
        };
        let store = McpOAuthTokenStore {
            tokens: BTreeMap::from([
                (
                    "linear".to_string(),
                    McpOAuthToken {
                        access_token: "linear-token".to_string(),
                        refresh_token: None,
                        token_type: Some("Bearer".to_string()),
                        expires_at_ms: Some(now_ms() + 3_600_000),
                        scope: None,
                    },
                ),
                (
                    "expired-one".to_string(),
                    McpOAuthToken {
                        access_token: "stale".to_string(),
                        refresh_token: Some("refresh".to_string()),
                        token_type: None,
                        expires_at_ms: Some(1),
                        scope: None,
                    },
                ),
            ]),
        };

        let report = inject_oauth_headers(&mut settings, &oauth, &store, now_ms(), 0);
        assert_eq!(report.injected, vec!["linear".to_string()]);
        assert_eq!(report.expired, vec!["expired-one".to_string()]);
        assert_eq!(report.missing, vec!["missing-one".to_string()]);

        let McpServerConfig::StreamableHttp(linear) = &settings.mcp_servers["linear"] else {
            panic!("linear stays streamable-http");
        };
        let headers = linear.headers.as_ref().unwrap();
        assert_eq!(
            headers.get("Authorization"),
            Some(&serde_json::Value::String(
                "Bearer linear-token".to_string()
            ))
        );
        assert_eq!(
            headers.get("X-Trace"),
            Some(&serde_json::Value::String("1".to_string()))
        );

        let McpServerConfig::StreamableHttp(expired) = &settings.mcp_servers["expired-one"] else {
            panic!("expired-one stays streamable-http");
        };
        assert!(expired.headers.is_none());

        let McpServerConfig::StreamableHttp(plain) = &settings.mcp_servers["plain"] else {
            panic!("plain stays streamable-http");
        };
        assert!(plain.headers.is_none());
    }

    #[test]
    fn authorize_url_carries_pkce_state_resource_and_scope() {
        let server = server_config();
        let url = build_authorize_url(
            &server,
            "http://127.0.0.1:61234/callback",
            "state-123",
            "challenge-abc",
        )
        .unwrap();
        let parsed = url::Url::parse(&url).unwrap();
        let query: std::collections::HashMap<String, String> = parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(query.get("response_type").map(String::as_str), Some("code"));
        assert_eq!(
            query.get("client_id").map(String::as_str),
            Some("mcp-client")
        );
        assert_eq!(
            query.get("redirect_uri").map(String::as_str),
            Some("http://127.0.0.1:61234/callback")
        );
        assert_eq!(
            query.get("code_challenge").map(String::as_str),
            Some("challenge-abc")
        );
        assert_eq!(
            query.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert_eq!(query.get("state").map(String::as_str), Some("state-123"));
        assert_eq!(query.get("scope").map(String::as_str), Some("read write"));
        assert_eq!(
            query.get("resource").map(String::as_str),
            Some("https://mcp.example.com/mcp")
        );
    }

    #[test]
    fn token_store_round_trips_and_restricts_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("mcp-oauth-tokens.json");
        let mut store = McpOAuthTokenStore::default();
        store.tokens.insert(
            "linear".to_string(),
            McpOAuthToken {
                access_token: "access".to_string(),
                refresh_token: Some("refresh".to_string()),
                token_type: Some("Bearer".to_string()),
                expires_at_ms: Some(123),
                scope: Some("read".to_string()),
            },
        );
        save_token_store(&path, &store).unwrap();
        let loaded = load_token_store(&path).unwrap();
        assert_eq!(loaded, store);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Missing file loads as an empty store; corrupt JSON fails loudly.
        assert_eq!(
            load_token_store(&dir.path().join("absent.json")).unwrap(),
            McpOAuthTokenStore::default()
        );
        std::fs::write(dir.path().join("broken.json"), "{not json").unwrap();
        assert!(load_token_store(&dir.path().join("broken.json")).is_err());
    }

    #[test]
    fn token_store_path_prefers_settings_dir_then_project_meta() {
        let settings = Path::new("/tmp/settings");
        let project = Path::new("/tmp/project");
        assert_eq!(
            get_token_store_path(Some(settings), Some(project)),
            Some(settings.join(DEFAULT_MCP_OAUTH_TOKEN_STORE_FILE))
        );
        assert_eq!(
            get_token_store_path(None, Some(project)),
            Some(
                project
                    .join(".wf")
                    .join("meta")
                    .join(DEFAULT_MCP_OAUTH_TOKEN_STORE_FILE)
            )
        );
        assert!(get_token_store_path(None, None).is_none());
    }

    #[tokio::test]
    async fn loopback_binds_ephemeral_port_and_rejects_state_mismatch() {
        let callback = bind_loopback_callback("http://127.0.0.1:0/callback")
            .await
            .unwrap();
        let parsed = url::Url::parse(&callback.redirect_uri).unwrap();
        assert_ne!(parsed.port(), Some(0));
        let url = callback.redirect_uri.clone();
        tokio::spawn(async move {
            let parsed = url::Url::parse(&url).unwrap();
            let stream = tokio::net::TcpStream::connect(("127.0.0.1", parsed.port().unwrap()))
                .await
                .unwrap();
            drop(stream);
        });
        // A connection without a query is answered 404 and the waiter keeps
        // waiting; the next request with a bad state fails the wait.
        let connect_url = callback.redirect_uri.clone();
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let parsed = url::Url::parse(&connect_url).unwrap();
            let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", parsed.port().unwrap()))
                .await
                .unwrap();
            stream
                .write_all(
                    b"GET /callback?code=abc&state=wrong HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
                )
                .await
                .unwrap();
            drop(stream);
        });
        let result =
            wait_loopback_callback(callback.listener, "expected-state", Duration::from_secs(5))
                .await;
        assert!(result.is_err());
    }
}
