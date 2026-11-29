use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatelessToolConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatefulToolConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BuiltinToolConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RestToolConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<crate::Metadata>,
    /// Per-call timeout in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_delay: Option<u64>,
    /// Default HTTP method applied when the call parameters do not provide
    /// one. The method can always be overridden per call via `parameters.method`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
}

/// Longest per-call timeout a REST tool may request. The executor default is a
/// minute; ten minutes is the ceiling past which a tool call stops being a call
/// and starts being a stuck execution.
pub const REST_MAX_TIMEOUT_MS: u64 = 600_000;

/// Highest retry count a REST tool may request.
pub const REST_MAX_RETRIES: u32 = 5;

/// Why a REST base URL is not acceptable, `None` when it is.
///
/// The rules are admission policy, not a security boundary: they stop the two
/// mistakes a configuration can make silently — plaintext transport of
/// credentials and pointing the host at its own network.
pub fn rest_base_url_problem(url: &str) -> Option<String> {
    let Some((scheme, rest)) = url.split_once("://") else {
        return Some("missing scheme".to_string());
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return Some(format!("scheme must be https, not {scheme}"));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = rest_host(authority);
    if host.is_empty() {
        return Some("missing host".to_string());
    }
    if is_local_or_private_host(&host) {
        return Some("host is loopback, private or a cloud metadata endpoint".to_string());
    }
    None
}

/// Host part of an authority, dropping an IPv6 bracket notation port.
fn rest_host(authority: &str) -> String {
    if let Some(inner) = authority.strip_prefix('[') {
        // `[::1]:8443` -> `::1`
        return inner
            .split(']')
            .next()
            .unwrap_or(inner)
            .to_ascii_lowercase();
    }
    authority
        .split(':')
        .next()
        .unwrap_or(authority)
        .to_ascii_lowercase()
}

/// Whether the host reaches back into the local machine or a cloud metadata
/// service.
pub fn is_local_or_private_host(host: &str) -> bool {
    if host == "localhost" || host.ends_with(".localhost") || host == "metadata.google.internal" {
        return true;
    }
    if let Ok(address) = host.parse::<std::net::IpAddr>() {
        return match address {
            std::net::IpAddr::V4(v4) => {
                v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || v4.is_unspecified()
                    || v4.is_broadcast()
                    || v4.octets()[0] == 0
            }
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unspecified()
                    // unique local (fc00::/7) and link local (fe80::/10)
                    || (v6.segments()[0] & 0xfe00) == 0xfc00
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
                    // IPv4-mapped addresses reach the same private ranges
                    || v6.to_ipv4_mapped().is_some_and(|v4| {
                        v4.is_loopback() || v4.is_private() || v4.is_link_local()
                    })
            }
        };
    }
    false
}



#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpToolConfig {
    pub server_name: String,
    pub tool_name: String,
    /// Per-call timeout in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "tool_type", rename_all = "snake_case")]
pub enum ToolConfig {
    Stateless(StatelessToolConfig),
    Stateful(StatefulToolConfig),
    Rest(RestToolConfig),
    Builtin(BuiltinToolConfig),
    Mcp(McpToolConfig),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plaintext_and_missing_schemes_are_rejected() {
        assert!(rest_base_url_problem("http://api.example.com").is_some());
        assert!(rest_base_url_problem("api.example.com").is_some());
    }

    #[test]
    fn loopback_private_and_metadata_hosts_are_rejected() {
        for url in [
            "https://localhost:8080",
            "https://127.0.0.1",
            "https://10.1.2.3/api",
            "https://172.16.0.1",
            "https://192.168.1.10",
            "https://169.254.169.254/latest/meta-data",
            "https://[::1]:8443",
            "https://metadata.google.internal",
            "https://svc.internal.localhost",
        ] {
            assert!(
                rest_base_url_problem(url).is_some(),
                "{url} should be rejected"
            );
        }
    }

    #[test]
    fn public_https_hosts_pass() {
        for url in [
            "https://api.example.com",
            "https://api.example.com/v1/",
            "https://user:pass@api.example.com:8443/v1?x=1",
            "https://8.8.8.8",
        ] {
            assert!(rest_base_url_problem(url).is_none(), "{url} should pass");
        }
    }
}
