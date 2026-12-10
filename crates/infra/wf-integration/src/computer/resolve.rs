//! Turning a validated config into a process or a URL.
//!
//! Two facts decide the outcome: which backend is configured, and whether a
//! bearer token is needed. The token is read here, once, so no other layer has
//! to know where it lives and no snapshot can accidentally carry it.

use wf_types::tool::mcp_connection::{
    McpServerConfig, McpServerConfigBase, McpServerLifecycle, McpStdioConfig,
    McpStreamableHttpConfig,
};

use super::config::{ComputerBackend, ComputerConfig};
use super::error::ComputerError;

/// Header carrying the bearer token on the container transport.
const AUTHORIZATION_HEADER: &str = "Authorization";

/// Read the bearer token from the configured environment variable, then the
/// configured file. `Ok(None)` means no token was configured at all, which is
/// a legitimate deployment for a driver that trusts its local caller.
pub fn resolve_computer_token(config: &ComputerConfig) -> Result<Option<String>, ComputerError> {
    if let Some(name) = config
        .token_env
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        if let Ok(value) = std::env::var(name) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Ok(Some(trimmed.to_string()));
            }
        }
        // Fall through to the file only when one is configured: an unset
        // variable with no file is a configuration mistake worth reporting.
        if config.token_file.is_none() {
            return Err(ComputerError::TokenUnreadable {
                source: format!("env:{name}"),
                detail: "variable is unset or empty".to_string(),
            });
        }
    }
    if let Some(path) = config
        .token_file
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        let text =
            std::fs::read_to_string(path).map_err(|error| ComputerError::TokenUnreadable {
                source: format!("file:{path}"),
                detail: error.to_string(),
            })?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(ComputerError::TokenUnreadable {
                source: format!("file:{path}"),
                detail: "file is empty".to_string(),
            });
        }
        return Ok(Some(trimmed.to_string()));
    }
    Ok(None)
}

/// MCP server descriptor for the configured backend.
///
/// `binary` is the resolved absolute executable (desktop only). `token` is the
/// value returned by [`resolve_computer_token`]; it is copied into the request
/// headers and never logged.
pub fn computer_server_config(
    config: &ComputerConfig,
    binary: Option<&str>,
    token: Option<&str>,
) -> Result<McpServerConfig, ComputerError> {
    let base = || McpServerConfigBase {
        disabled: None,
        // The connection manager reads this in seconds; the section is in
        // milliseconds, so round up rather than truncating to zero.
        timeout: Some(config.call_timeout_ms.div_ceil(1_000).max(1)),
        always_allow: None,
        disabled_tools: None,
        lifecycle: Some(McpServerLifecycle::Eager),
        idle_timeout: None,
        health_check_interval: None,
    };
    match config.backend {
        ComputerBackend::Desktop => {
            let command = binary
                .map(str::to_string)
                .unwrap_or_else(|| config.binary.trim().to_string());
            if command.is_empty() {
                return Err(ComputerError::Config(
                    "computer binary must not be blank".to_string(),
                ));
            }
            Ok(McpServerConfig::Stdio(McpStdioConfig {
                base: base(),
                command,
                args: Some(config.stdio_args()),
                cwd: None,
                env: Some(config.driver_env()),
            }))
        }
        ComputerBackend::Container => {
            let url = config
                .url
                .as_deref()
                .map(str::trim)
                .filter(|url| !url.is_empty())
                .ok_or_else(|| {
                    ComputerError::Config(
                        "computer url is required for the container backend".to_string(),
                    )
                })?
                .to_string();
            let headers = token.map(|token| {
                let mut headers = wf_types::Metadata::new();
                headers.insert(
                    AUTHORIZATION_HEADER.to_string(),
                    serde_json::Value::String(format!("Bearer {token}")),
                );
                headers
            });
            Ok(McpServerConfig::StreamableHttp(McpStreamableHttpConfig {
                base: base(),
                url,
                headers,
                proxy: config.proxy.clone(),
                no_proxy: config.no_proxy.clone(),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::computer::config::ComputerPermissionMode;

    fn container(url: &str) -> ComputerConfig {
        ComputerConfig {
            enabled: true,
            backend: ComputerBackend::Container,
            url: Some(url.to_string()),
            ..ComputerConfig::default()
        }
    }

    #[test]
    fn desktop_descriptor_carries_args_and_env() {
        let config = ComputerConfig {
            enabled: true,
            permission_mode: ComputerPermissionMode::Bounded,
            call_timeout_ms: 1_500,
            ..ComputerConfig::default()
        };
        let server = computer_server_config(&config, Some("/opt/cua-driver"), None).expect("built");
        match server {
            McpServerConfig::Stdio(stdio) => {
                assert_eq!(stdio.command, "/opt/cua-driver");
                assert_eq!(stdio.args.as_deref(), Some(&["mcp".to_string()][..]));
                assert_eq!(stdio.base.timeout, Some(2));
                assert_eq!(stdio.base.lifecycle, Some(McpServerLifecycle::Eager));
                let env = stdio.env.expect("env");
                assert_eq!(
                    env.get("CUA_DRIVER_PERMISSION_MODE")
                        .and_then(|value| value.as_str()),
                    Some("bounded")
                );
            }
            McpServerConfig::StreamableHttp(_) => panic!("expected stdio"),
        }
    }

    #[test]
    fn container_descriptor_carries_the_bearer_header() {
        let server =
            computer_server_config(&container("http://127.0.0.1:3211/mcp"), None, Some("t0k"))
                .expect("built");
        match server {
            McpServerConfig::StreamableHttp(http) => {
                assert_eq!(http.url, "http://127.0.0.1:3211/mcp");
                let headers = http.headers.expect("headers");
                assert_eq!(
                    headers
                        .get("Authorization")
                        .and_then(|value| value.as_str()),
                    Some("Bearer t0k")
                );
            }
            McpServerConfig::Stdio(_) => panic!("expected streamable http"),
        }
    }

    #[test]
    fn a_token_less_container_has_no_authorization_header() {
        let server = computer_server_config(&container("http://127.0.0.1:3211/mcp"), None, None)
            .expect("built");
        match server {
            McpServerConfig::StreamableHttp(http) => assert!(http.headers.is_none()),
            McpServerConfig::Stdio(_) => panic!("expected streamable http"),
        }
    }

    #[test]
    fn a_missing_token_variable_is_reported() {
        let config = ComputerConfig {
            token_env: Some("WF_TEST_COMPUTER_TOKEN_ABSENT".to_string()),
            ..container("http://127.0.0.1:3211/mcp")
        };
        let error = resolve_computer_token(&config).expect_err("unset variable");
        assert!(error.is_missing_material());
    }

    #[test]
    fn a_token_file_is_read_and_trimmed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("token");
        std::fs::write(&path, "  s3cret\n").expect("write");
        let config = ComputerConfig {
            token_file: Some(path.display().to_string()),
            ..container("http://127.0.0.1:3211/mcp")
        };
        assert_eq!(
            resolve_computer_token(&config).expect("token"),
            Some("s3cret".to_string())
        );
    }

    #[test]
    fn no_token_configured_is_not_an_error() {
        assert_eq!(
            resolve_computer_token(&container("http://127.0.0.1:3211/mcp")).expect("none"),
            None
        );
    }

    #[test]
    fn container_proxy_settings_pass_through() {
        let mut config = container("http://127.0.0.1:3211/mcp");
        config.proxy = Some("http://proxy.example:8080".to_string());
        config.no_proxy = Some(vec!["127.0.0.1".to_string()]);
        let server = computer_server_config(&config, None, None).expect("built");
        match server {
            McpServerConfig::StreamableHttp(http) => {
                assert_eq!(
                    http.proxy.as_deref(),
                    Some("http://proxy.example:8080")
                );
                assert_eq!(
                    http.no_proxy.as_deref(),
                    Some(&vec!["127.0.0.1".to_string()][..])
                );
            }
            McpServerConfig::Stdio(_) => panic!("expected streamable http"),
        }
        let plain = computer_server_config(
            &container("http://127.0.0.1:3211/mcp"),
            None,
            None,
        )
        .expect("built");
        match plain {
            McpServerConfig::StreamableHttp(http) => {
                assert!(http.proxy.is_none());
                assert!(http.no_proxy.is_none());
            }
            McpServerConfig::Stdio(_) => panic!("expected streamable http"),
        }
    }
}
