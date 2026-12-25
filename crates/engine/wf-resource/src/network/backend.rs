//! Shared transport helpers for concrete search backends.

use std::collections::HashSet;
use std::io;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{ACCEPT, ACCEPT_LANGUAGE};
use reqwest::Url;
use wf_tools::{
    ip_is_private_network, redact_transport_error, NetworkDomainPolicy, NetworkProxy,
    WebSearchResult,
};

/// DNS resolver enforcing the private-network IP floor at connection
/// time. Every connection (initial or redirect hop) resolves through
/// here, denied-range addresses are filtered out, and only the surviving
/// addresses reach the connector — closing the resolve-then-connect
/// rebinding window. Hosts exempted in the policy keep all addresses.
/// Proxied requests resolve at the proxy instead and bypass this layer.
struct PrivateNetworkResolver {
    policy: NetworkDomainPolicy,
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

impl Resolve for PrivateNetworkResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        let policy = self.policy.clone();
        Box::pin(async move {
            resolve_with_floor(host, &policy)
                .await
                .map(|addrs| Box::new(addrs.into_iter()) as Addrs)
                .map_err(|e| Box::new(e) as BoxError)
        })
    }
}

async fn resolve_with_floor(host: String, policy: &NetworkDomainPolicy) -> io::Result<Vec<SocketAddr>> {
    let exempt = policy.is_private_network_exempt(&host);
    let denied = |ip: IpAddr| !exempt && ip_is_private_network(ip);
    if let Ok(ip) = host.parse::<IpAddr>() {
        if denied(ip) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("private network address {ip} blocked for host '{host}'"),
            ));
        }
        return Ok(vec![SocketAddr::new(ip, 0)]);
    }
    let resolved = tokio::net::lookup_host((host.as_str(), 0))
        .await?
        .collect::<Vec<_>>();
    let kept: Vec<SocketAddr> = resolved
        .into_iter()
        .filter(|addr| !denied(addr.ip()))
        .collect();
    if kept.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("all resolved addresses are private network addresses for host '{host}'"),
        ));
    }
    Ok(kept)
}

/// Shared hard bound for search backend response bodies.
pub const SEARCH_RESPONSE_LIMIT_BYTES: usize = 2_000_000;

/// Redirect cap used when a caller has no explicit transport setting.
pub const DEFAULT_MAX_REDIRECTS: usize = 10;

/// Builds one reqwest client per backend, with that backend's own timeout,
/// user agent, proxy route, redirect cap and domain policy. The domain policy
/// is checked on the initial target and on every redirect hop; the hop count
/// is bounded independently of the per-request timeout.
pub struct SearchBackendClient;

impl SearchBackendClient {
    pub fn build(
        timeout_ms: u64,
        user_agent: &str,
        proxy: &NetworkProxy,
        domain_policy: &NetworkDomainPolicy,
        max_redirects: usize,
    ) -> Result<reqwest::Client, String> {
        let policy = domain_policy.clone();
        let mut default_headers = reqwest::header::HeaderMap::new();
        default_headers.insert(
            ACCEPT,
            reqwest::header::HeaderValue::from_static(
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            ),
        );
        default_headers.insert(
            ACCEPT_LANGUAGE,
            reqwest::header::HeaderValue::from_static("en-US,en;q=0.9"),
        );
        let mut builder = reqwest::Client::builder()
            .dns_resolver(Arc::new(PrivateNetworkResolver {
                policy: domain_policy.clone(),
            }))
            .timeout(std::time::Duration::from_millis(timeout_ms.max(1)))
            .connect_timeout(std::time::Duration::from_millis(
                timeout_ms.clamp(1, 10_000),
            ))
            .default_headers(default_headers)
            .user_agent(user_agent)
            .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                if let Err(reason) = policy.allows_url(attempt.url().as_str()) {
                    return attempt.error(io::Error::new(io::ErrorKind::PermissionDenied, reason));
                }
                if attempt.previous().len() >= max_redirects {
                    return attempt.error(io::Error::other(format!(
                        "too many redirects (limit {max_redirects})"
                    )));
                }
                attempt.follow()
            }));
        if let Some(url) = proxy.url.as_deref() {
            let route =
                llm_proxy::build_proxy(url, &proxy.no_proxy).map_err(redact_transport_error)?;
            builder = builder.proxy(route);
        }
        builder.build().map_err(redact_transport_error)
    }
}

/// Validate a configured endpoint against the host domain policy before a
/// request is dispatched.
pub fn enforce_endpoint(endpoint: &str, policy: &NetworkDomainPolicy) -> Result<(), String> {
    policy.allows_url(endpoint)
}

/// Normalize one result URL into an http(s) absolute form. Unsafe schemes and
/// malformed values are dropped instead of reaching the model as citations.
pub fn normalize_result_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let candidate = raw
        .strip_prefix("//")
        .map(|rest| format!("https:{rest}"))
        .unwrap_or_else(|| raw.to_string());
    let url = Url::parse(&candidate).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.to_string())
}

/// Keep the first occurrence of each result URL up to `limit`.
pub fn dedup_results(results: Vec<WebSearchResult>, limit: usize) -> Vec<WebSearchResult> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(results.len().min(limit));
    for result in results {
        if out.len() >= limit {
            break;
        }
        if seen.insert(result.url.clone()) {
            out.push(result);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_result_urls() {
        assert_eq!(
            normalize_result_url("//example.com/a").as_deref(),
            Some("https://example.com/a")
        );
        assert_eq!(
            normalize_result_url("https://example.com").as_deref(),
            Some("https://example.com/")
        );
        assert_eq!(normalize_result_url("javascript:alert(1)"), None);
        assert_eq!(normalize_result_url("not a url"), None);
    }

    #[test]
    fn deduplicates_by_result_url() {
        let hit = |url: &str| WebSearchResult {
            title: "title".into(),
            url: url.into(),
            snippet: String::new(),
        };
        let results = dedup_results(
            vec![
                hit("https://example.com/a"),
                hit("https://example.com/a"),
                hit("https://example.com/b"),
            ],
            1,
        );
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].url, "https://example.com/a");
    }

    #[test]
    fn endpoint_policy_rejects_unlisted_hosts() {
        let policy = NetworkDomainPolicy::new(Some(vec!["example.com".into()]), None);
        assert!(enforce_endpoint("https://api.example.com/search", &policy).is_ok());
        assert!(enforce_endpoint("https://api.other.test/search", &policy).is_err());
    }

    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn spawn_redirect_chain(hops: usize) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local redirect server");
        let address = listener.local_addr().expect("resolve address");
        std::thread::spawn(move || {
            for (index, stream) in listener.incoming().flatten().enumerate() {
                let mut stream = stream;
                let mut request = [0u8; 2048];
                let _ = stream.read(&mut request);
                let response = if index < hops {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{address}/hop{index}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                        .to_string()
                };
                let _ = stream.write_all(response.as_bytes());
            }
        });
        format!("http://{address}/start")
    }

    fn loopback_exempt_policy() -> NetworkDomainPolicy {
        NetworkDomainPolicy::default()
            .with_private_network_exemptions(vec!["127.0.0.1".into()])
    }

    fn error_detail(error: &reqwest::Error) -> String {
        let mut detail = error.to_string();
        let mut source = std::error::Error::source(error);
        while let Some(cause) = source {
            detail.push(' ');
            detail.push_str(&cause.to_string());
            source = cause.source();
        }
        detail
    }

    #[tokio::test]
    async fn redirect_cap_stops_long_chains() {
        let url = spawn_redirect_chain(10);
        let client = SearchBackendClient::build(
            5_000,
            "test",
            &NetworkProxy::default(),
            &loopback_exempt_policy(),
            2,
        )
        .expect("client builds");
        let error = client
            .get(&url)
            .send()
            .await
            .expect_err("redirect chain exceeds the cap");
        let mut detail = error.to_string();
        let mut source = std::error::Error::source(&error);
        while let Some(cause) = source {
            detail.push(' ');
            detail.push_str(&cause.to_string());
            source = cause.source();
        }
        assert!(detail.contains("too many redirects"), "detail: {detail}");
    }

    #[tokio::test]
    async fn redirect_cap_allows_short_chains() {
        let url = spawn_redirect_chain(1);
        let client = SearchBackendClient::build(
            5_000,
            "test",
            &NetworkProxy::default(),
            &loopback_exempt_policy(),
            5,
        )
        .expect("client builds");
        let response = client.get(&url).send().await.expect("short chain succeeds");
        assert!(response.status().is_success());
    }

    #[test]
    fn loopback_literal_is_blocked_at_dispatch_without_exemption() {
        // IP literals bypass DNS resolvers, so the dispatch gate
        // (enforce_endpoint, used by every backend before sending) is
        // the floor for the initial request; exemption lifts it.
        let url = spawn_redirect_chain(0);
        let denied = enforce_endpoint(&url, &NetworkDomainPolicy::default())
            .expect_err("loopback must be floored");
        assert!(denied.contains("private network"), "{denied}");
        assert!(enforce_endpoint(&url, &loopback_exempt_policy()).is_ok());
    }

    fn spawn_redirect_to(location: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local redirect server");
        let address = listener.local_addr().expect("resolve address");
        let location = location.to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut request = [0u8; 2048];
                let _ = stream.read(&mut request);
                let response = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        format!("http://{address}/start")
    }

    #[tokio::test]
    async fn redirect_to_metadata_ip_is_blocked_at_resolve() {
        let url = spawn_redirect_to("http://169.254.169.254/latest/meta-data/");
        let client = SearchBackendClient::build(
            5_000,
            "test",
            &NetworkProxy::default(),
            &loopback_exempt_policy(),
            5,
        )
        .expect("client builds");
        let error = client
            .get(&url)
            .send()
            .await
            .expect_err("metadata redirect must be floored");
        let detail = error_detail(&error);
        assert!(detail.contains("private network"), "detail: {detail}");
    }
}
