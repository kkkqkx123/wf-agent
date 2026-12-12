//! Target resolution and request assembly.
//!
//! A probe sends whatever the operator wrote, but the connection details
//! (base URL, auth headers, profile headers, proxy) must stay identical to
//! what the gateway would do for the same profile. That is why URL joining
//! and auth injection delegate to the shared codec helpers instead of being
//! re-derived here.

use std::collections::BTreeMap;

use reqwest::Method;
use wf_llm::{apply_auth_and_headers, compose_proxy_url, credential_key, endpoint_url};
use wf_types::llm::{LlmFormat, LlmProfile};

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

use super::types::{EndpointTarget, ProbeRequestSpec, ProbeTarget, RequestEcho};

/// Header names carrying a credential. Protected from operator overrides
/// whenever the target actually injects one.
const AUTH_HEADERS: [&str; 3] = ["authorization", "x-api-key", "x-goog-api-key"];

/// Shortest secret worth masking; below this a blind replacement would
/// corrupt unrelated text.
const MIN_SECRET_CHARS: usize = 8;

/// Hard ceiling for one probe, matching the REST tool ceiling so neither
/// path can hold a connection indefinitely.
const MAX_TIMEOUT_MS: u64 = 600_000;

/// Default budget when neither the case nor the profile sets one.
const DEFAULT_TIMEOUT_MS: u64 = 30_000;

/// Upper bound for operator-requested retries.
const MAX_RETRIES: u32 = 5;

/// A target with its credentials already resolved into the profile.
pub(super) struct ResolvedTarget {
    pub profile: LlmProfile,
    pub base_url: String,
    pub model: Option<String>,
    /// Values that must never leave the process verbatim.
    pub secrets: Vec<String>,
}

/// Resolve a probe target into a usable profile plus base URL.
pub(super) async fn resolve_target(
    ctx: &ApiContext,
    target: &ProbeTarget,
) -> ApiResult<ResolvedTarget> {
    if let Some(profile_id) = target.profile_id.as_deref() {
        if profile_id.trim().is_empty() {
            return Err(ApiError::Validation("profile_id must not be empty".into()));
        }
        let stored = ctx
            .llm_gateway
            .profile_registry()
            .get(profile_id)
            .ok_or_else(|| crate::infra::error::not_found("profile", profile_id))?;
        let mut profile = stored;
        if let Some(registry) = ctx.llm_gateway.auth_registry() {
            // OAuth-backed profiles only become callable once the registry
            // has injected the live access token; refreshing here is the
            // same path a real request takes.
            match registry.apply(&profile).await {
                Ok(Some(resolved)) => profile = resolved.profile,
                Ok(None) => {}
                Err(err) => {
                    return Err(ApiError::Validation(format!(
                        "credential resolution failed: {err}"
                    )))
                }
            }
        }
        let base_url = profile
            .base_url
            .clone()
            .filter(|url| !url.trim().is_empty())
            .ok_or_else(|| {
                ApiError::Validation(format!(
                    "profile '{profile_id}' has no base_url; pass an ad-hoc endpoint instead"
                ))
            })?;
        let model = target
            .model
            .clone()
            .or_else(|| (!profile.model.is_empty()).then(|| profile.model.clone()));
        let secrets = secret_values(&profile);
        return Ok(ResolvedTarget {
            profile,
            base_url,
            model,
            secrets,
        });
    }

    let Some(endpoint) = target.endpoint.as_ref() else {
        return Err(ApiError::Validation(
            "either profile_id or endpoint is required".into(),
        ));
    };
    resolve_endpoint(endpoint, target.model.clone())
}

fn resolve_endpoint(endpoint: &EndpointTarget, model: Option<String>) -> ApiResult<ResolvedTarget> {
    let base_url = endpoint.base_url.trim();
    if base_url.is_empty() {
        return Err(ApiError::Validation("endpoint.base_url is required".into()));
    }
    let api_key = endpoint
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_string);
    // Built through serde because the profile carries several dozen optional
    // fields; naming only the ones a probe needs keeps this stable.
    let profile: LlmProfile = serde_json::from_value(serde_json::json!({
        "id": "probe-adhoc",
        "name": "probe-adhoc",
        "format": LlmFormat::OpenaiChat,
        "model": model.clone().unwrap_or_default(),
        "api_key": api_key,
        "base_url": base_url,
        "auth_type": endpoint.auth_type.as_deref().filter(|value| !value.is_empty()),
        "proxy": endpoint.proxy.as_deref().filter(|value| !value.is_empty()),
    }))
    .map_err(|err| ApiError::Validation(format!("invalid endpoint target: {err}")))?;
    let secrets = secret_values(&profile);
    Ok(ResolvedTarget {
        profile,
        base_url: base_url.to_string(),
        model,
        secrets,
    })
}

fn secret_values(profile: &LlmProfile) -> Vec<String> {
    let mut secrets: Vec<String> = profile
        .api_key
        .iter()
        .filter(|key| key.chars().count() >= MIN_SECRET_CHARS)
        .cloned()
        .collect();
    for name in AUTH_HEADERS {
        if let Some(value) = lookup_header(&profile.headers, name) {
            if value.chars().count() >= MIN_SECRET_CHARS {
                secrets.push(value);
            }
        }
        if let Some(value) = lookup_header(&profile.custom_headers, name) {
            if value.chars().count() >= MIN_SECRET_CHARS {
                secrets.push(value);
            }
        }
    }
    secrets
}

fn lookup_header(headers: &Option<wf_types::Metadata>, name: &str) -> Option<String> {
    headers.as_ref().and_then(|table| {
        table
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .and_then(|(_, value)| value.as_str().map(str::to_string))
    })
}

/// A request ready to be sent, plus the echo shown to the operator.
pub(super) struct BuiltRequest {
    pub echo: RequestEcho,
    pub client: reqwest::Client,
    pub request: reqwest::Request,
}

/// Assemble the outgoing request.
pub(super) async fn build_request(
    ctx: &ApiContext,
    target: &ResolvedTarget,
    spec: &ProbeRequestSpec,
    vars: &BTreeMap<String, String>,
) -> ApiResult<BuiltRequest> {
    let client = build_client(ctx, target, spec).await?;

    let url = compose_url(target, spec, vars)?;
    reject_blocked_host(&url)?;
    let method = Method::from_bytes(spec.method.trim().to_ascii_uppercase().as_bytes())
        .map_err(|_| ApiError::Validation(format!("invalid HTTP method '{}'", spec.method)))?;

    let mut table = header_table(&target.profile, &spec.headers, &target.secrets, vars)?;
    let body = match spec.body.as_deref() {
        Some(raw) if !raw.is_empty() => {
            if raw.contains("{{api_key}}") {
                return Err(ApiError::Validation(
                    "{{api_key}} is not allowed in the body; use a header or query instead".into(),
                ));
            }
            Some(interpolate(raw, vars)?)
        }
        _ => None,
    };
    if let Some(body) = body.as_deref() {
        if !table
            .keys()
            .any(|key| key.eq_ignore_ascii_case("content-type"))
        {
            let content_type = if looks_like_json(body) {
                "application/json"
            } else {
                "text/plain; charset=utf-8"
            };
            table.insert("content-type".to_string(), content_type.to_string());
        }
    }

    let mut builder = client.request(method.clone(), &url);
    // Auth injection delegates to the shared codec path so a probe cannot
    // disagree with a real call about which header carries the key. Profile
    // header layers are stripped from this clone because the merged table
    // below is the single owner of header precedence.
    let mut auth_only = target.profile.clone();
    auth_only.headers = None;
    auth_only.custom_headers = None;
    auth_only.identity = None;
    let default_auth = target
        .profile
        .auth_type
        .as_deref()
        .unwrap_or("bearer")
        .to_string();
    builder = apply_auth_and_headers(builder, &auth_only, &default_auth);

    for (name, value) in &table {
        builder = builder.header(name, value);
    }
    if let Some(body) = body.as_deref() {
        builder = builder.body(body.to_string());
    }
    builder = builder.timeout(std::time::Duration::from_millis(timeout_ms(target, spec)));

    let request = builder
        .build()
        .map_err(|err| ApiError::Validation(format!("cannot build request: {err}")))?;

    let mut echo_headers = table.clone();
    let mut masked = Vec::new();
    for (name, value) in echo_headers.iter_mut() {
        let masked_value = mask_secrets(value, &target.secrets);
        if masked_value != *value {
            masked.push(name.clone());
            *value = masked_value;
        }
    }
    let echo = RequestEcho {
        method: method.as_str().to_string(),
        url: mask_secrets(&url, &target.secrets),
        headers: echo_headers,
        body: body
            .as_deref()
            .map(|body| mask_secrets(body, &target.secrets)),
        masked_headers: masked,
    };

    Ok(BuiltRequest {
        echo,
        client,
        request,
    })
}

async fn build_client(
    ctx: &ApiContext,
    target: &ResolvedTarget,
    spec: &ProbeRequestSpec,
) -> ApiResult<reqwest::Client> {
    let proxy = resolve_proxy_url(ctx, target.profile.proxy.as_deref()).await?;
    let no_proxy = target.profile.no_proxy.clone().unwrap_or_default();
    let timeout_secs = (timeout_ms(target, spec).div_ceil(1000)).max(1);
    wf_llm::proxy::build_http_client(timeout_secs, proxy.as_deref(), &no_proxy)
        .map_err(|err| ApiError::Validation(format!("cannot build HTTP client: {err}")))
}

/// Compose the transient proxy address with its stored credential.
///
/// The route stays credential-free on disk; the composed address lives only
/// in this call and is never logged or echoed.
async fn resolve_proxy_url(ctx: &ApiContext, route: Option<&str>) -> ApiResult<Option<String>> {
    let Some(route) = route else {
        return Ok(None);
    };
    let Some(registry) = ctx.llm_gateway.auth_registry() else {
        return Ok(Some(route.to_string()));
    };
    let key = credential_key(route);
    let stored = registry
        .store()
        .read(&key)
        .await
        .map_err(|err| ApiError::Validation(format!("proxy credential read failed: {err}")))?;
    let Some(credential) = stored else {
        return Ok(Some(route.to_string()));
    };
    match credential.as_proxy() {
        Ok(proxy) => compose_proxy_url(route, &proxy.username, &proxy.password)
            .map(Some)
            .map_err(|err| ApiError::Validation(format!("invalid proxy route: {err}"))),
        Err(_) => Ok(Some(route.to_string())),
    }
}

fn timeout_ms(target: &ResolvedTarget, spec: &ProbeRequestSpec) -> u64 {
    let from_spec = spec.timeout_ms.unwrap_or(0);
    let from_profile = target.profile.timeout.unwrap_or(0).saturating_mul(1000);
    let chosen = match (from_spec, from_profile) {
        (0, 0) => DEFAULT_TIMEOUT_MS,
        (0, profile) => profile,
        (spec, _) => spec,
    };
    chosen.clamp(1, MAX_TIMEOUT_MS)
}

/// Operator-requested retries, capped.
pub(super) fn retries(spec: &ProbeRequestSpec) -> u32 {
    spec.retry.unwrap_or(0).min(MAX_RETRIES)
}

fn compose_url(
    target: &ResolvedTarget,
    spec: &ProbeRequestSpec,
    vars: &BTreeMap<String, String>,
) -> ApiResult<String> {
    let path = interpolate(spec.path.trim(), vars)?;
    if path.starts_with("http://") || path.starts_with("https://") {
        return Ok(path);
    }
    // An empty path means "the base URL itself", which endpoint_url would
    // otherwise render as a trailing slash.
    if path.is_empty() {
        return Ok(target.base_url.trim_end_matches('/').to_string());
    }
    Ok(endpoint_url(&target.base_url, &path))
}

/// Reject link-local and cloud-metadata hosts before any connection is made.
///
/// Loopback and RFC1918 ranges stay allowed: local inference and LAN vLLM are
/// the primary use cases of the debug console. Only the ranges that reach
/// instance metadata are blocked. Matching is on the literal host; DNS names
/// are not resolved here because a probe is operator-driven and unprivileged.
fn reject_blocked_host(url: &str) -> ApiResult<()> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|_| ApiError::Validation(format!("invalid target URL '{url}'")))?;
    let Some(host) = parsed.host_str() else {
        return Ok(());
    };
    // url::Url may render an IPv6 host with surrounding brackets; strip them
    // before parsing so fe80::/10 literal addresses are still recognised.
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let blocked = match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(addr)) => addr.is_link_local(),
        Ok(std::net::IpAddr::V6(addr)) => {
            // fe80::/10 link-local; IPv4-mapped link-local reaches the same space.
            (addr.segments()[0] & 0xffc0) == 0xfe80
                || addr.to_ipv4_mapped().is_some_and(|v4| v4.is_link_local())
        }
        Err(_) => {
            let name = host.trim_end_matches('.').to_ascii_lowercase();
            name == "metadata.google.internal"
        }
    };
    if blocked {
        return Err(ApiError::Validation(format!(
            "target host in '{url}' is a link-local or metadata address and is not allowed"
        )));
    }
    Ok(())
}

/// Build the effective header table.
///
/// Precedence, weakest first: identity defaults, `profile.headers`,
/// `profile.custom_headers`, operator headers. Injected credentials win over
/// all of them — an operator typo there would otherwise surface as a
/// misleading 401.
fn header_table(
    profile: &LlmProfile,
    extra: &BTreeMap<String, String>,
    secrets: &[String],
    vars: &BTreeMap<String, String>,
) -> ApiResult<BTreeMap<String, String>> {
    let mut table: BTreeMap<String, String> = BTreeMap::new();
    if let Some(identity) = profile.identity.as_ref() {
        if let Some(user_agent) = identity.user_agent.as_deref() {
            table.insert("user-agent".to_string(), user_agent.to_string());
        }
        if let Some(app_url) = identity.app_url.as_deref() {
            table.insert("http-referer".to_string(), app_url.to_string());
        }
        if let Some(app_name) = identity.app_name.as_deref() {
            table.insert("x-title".to_string(), app_name.to_string());
        }
    }
    for layer in [&profile.headers, &profile.custom_headers] {
        if let Some(headers) = layer.as_ref() {
            for (name, value) in headers {
                if let Some(text) = value.as_str() {
                    table.insert(name.to_ascii_lowercase(), text.to_string());
                }
            }
        }
    }
    for (name, value) in extra {
        let key = name.trim().to_ascii_lowercase();
        if key.is_empty() {
            return Err(ApiError::Validation("header name must not be empty".into()));
        }
        table.insert(key, interpolate(value, vars)?);
    }

    if profile.api_key.is_some() {
        for name in AUTH_HEADERS {
            if !secrets.is_empty() && table.contains_key(name) {
                table.remove(name);
            }
        }
    }
    Ok(table)
}

/// Replace `{{name}}` with a variable value; unknown names are an error
/// rather than a silent literal.
fn interpolate(text: &str, vars: &BTreeMap<String, String>) -> ApiResult<String> {
    if !text.contains("{{") {
        return Ok(text.to_string());
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(ApiError::Validation(format!(
                "unterminated placeholder in '{text}'"
            )));
        };
        let name = after[..end].trim();
        let Some(value) = vars.get(name) else {
            return Err(ApiError::Validation(format!(
                "unbound placeholder '{{{{{name}}}}}'; supply it in vars or the matrix"
            )));
        };
        out.push_str(value);
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

fn looks_like_json(body: &str) -> bool {
    matches!(body.trim_start().chars().next(), Some('{') | Some('['))
}

/// Replace known secret values with a marker.
pub(super) fn mask_secrets(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        if secret.chars().count() < MIN_SECRET_CHARS {
            continue;
        }
        if out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), "***");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn placeholders_resolve_and_unknown_names_fail() {
        let resolved = interpolate("model={{model}}", &vars(&[("model", "gpt-4o")])).expect("ok");
        assert_eq!(resolved, "model=gpt-4o");
        let err = interpolate("model={{missing}}", &vars(&[])).expect_err("unbound");
        assert!(format!("{err}").contains("unbound"));
        let err = interpolate("model={{model", &vars(&[])).expect_err("unterminated");
        assert!(format!("{err}").contains("unterminated"));
    }

    #[test]
    fn secret_masking_skips_short_values() {
        let masked = mask_secrets("key=sk-1234567890", &["sk-1234567890".to_string()]);
        assert_eq!(masked, "key=***");
        let untouched = mask_secrets("key=short", &["short".to_string()]);
        assert_eq!(untouched, "key=short");
    }

    #[test]
    fn content_type_is_inferred_only_when_absent() {
        assert!(looks_like_json(" {\"a\":1}"));
        assert!(!looks_like_json("a=1"));
    }

    #[test]
    fn link_local_and_metadata_hosts_are_blocked() {
        for url in [
            "http://169.254.169.254/latest/meta-data",
            "http://metadata.google.internal/computeMetadata/v1",
            "http://[fe80::1]/v1",
        ] {
            assert!(
                reject_blocked_host(url).is_err(),
                "{url} should be rejected"
            );
        }
    }

    #[test]
    fn loopback_and_lan_hosts_stay_allowed() {
        for url in [
            "http://localhost:11434/v1/chat",
            "http://127.0.0.1:8000/v1",
            "http://192.168.1.10:8000/v1",
            "http://10.0.0.5/v1",
            "https://api.example.com/v1/chat",
        ] {
            assert!(reject_blocked_host(url).is_ok(), "{url} should be allowed");
        }
    }

    #[test]
    fn malformed_url_is_rejected() {
        assert!(reject_blocked_host("not a url").is_err());
    }
}
