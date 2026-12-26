use std::sync::Arc;

use wf_config::mcp_oauth::{
    get_token_store_path, inject_oauth_headers, load_and_merge_mcp_oauth_settings,
    load_token_store, refresh_expired_tokens, save_token_store, DEFAULT_TOKEN_LEEWAY_MS,
};
use wf_types::tool::mcp_connection::McpSettings;

use super::config::McpRuntimeConfig;

pub async fn init_mcp(
    config: &McpRuntimeConfig,
) -> Option<Arc<wf_tools::mcp::connection::McpConnectionManager>> {
    use wf_tools::mcp::connection::{McpConnectionManager, McpServerRegistry};

    if config.settings_dir.is_none() && config.project_root.is_none() {
        return None;
    }
    let mut settings = wf_config::mcp::try_load_and_merge_mcp_settings(
        config.settings_dir.as_deref(),
        config.project_root.as_deref(),
    );
    if settings.mcp_servers.is_empty() {
        return None;
    }

    apply_mcp_oauth(&mut settings, config).await;

    let registry = Arc::new(McpServerRegistry::new());
    let manager = Arc::new(McpConnectionManager::new(registry));
    for (name, server_config) in &settings.mcp_servers {
        if let Err(e) = manager.connect_server(name, server_config.clone()).await {
            tracing::warn!("MCP server '{}' failed to connect: {}", name, e);
        }
    }
    Some(manager)
}

/// Resolve OAuth-backed MCP servers before connecting: refresh expired
/// tokens whose store carries a refresh token, then inject the access token
/// as a static `Authorization` header. Best-effort: configuration, store or
/// refresh failures log warnings and leave the server's configured headers
/// untouched instead of aborting MCP startup for the other servers.
async fn apply_mcp_oauth(settings: &mut McpSettings, config: &McpRuntimeConfig) {
    // Match the CLI's default settings directory so `wf mcp login` and the
    // runtime resolve the same mcp-oauth.json and token store when no
    // explicit --settings-dir / WF_SETTINGS_DIR layer is configured.
    let effective_settings_dir = config
        .settings_dir
        .clone()
        .or_else(wf_config::file_layer::user_config_dir);
    let oauth = load_and_merge_mcp_oauth_settings(
        effective_settings_dir.as_deref(),
        config.project_root.as_deref(),
    );
    if oauth.servers.is_empty() {
        return;
    }
    let Some(store_path) = get_token_store_path(
        effective_settings_dir.as_deref(),
        config.project_root.as_deref(),
    ) else {
        tracing::warn!(
            "MCP OAuth is configured for {} server(s) but no token store location exists",
            oauth.servers.len()
        );
        return;
    };
    let mut store = match load_token_store(&store_path) {
        Ok(store) => store,
        Err(e) => {
            tracing::warn!(
                error = %e,
                "failed to load MCP OAuth token store; continuing without OAuth headers"
            );
            return;
        }
    };
    let now_ms = wf_common::now();
    let outcome = refresh_expired_tokens(&oauth, &mut store, now_ms, DEFAULT_TOKEN_LEEWAY_MS).await;
    if !outcome.refreshed.is_empty() {
        if let Err(e) = save_token_store(&store_path, &store) {
            tracing::warn!(error = %e, "failed to persist refreshed MCP OAuth tokens");
        } else {
            tracing::info!(servers = ?outcome.refreshed, "refreshed MCP OAuth tokens");
        }
    }
    for (server, error) in &outcome.failed {
        tracing::warn!(
            "MCP OAuth token refresh failed for server '{}': {}",
            server,
            error
        );
    }

    let report = inject_oauth_headers(settings, &oauth, &store, now_ms, DEFAULT_TOKEN_LEEWAY_MS);
    for server in &report.expired {
        tracing::warn!(
            "MCP server '{}' has an expired OAuth token and no usable refresh; run `wf mcp login {}`",
            server,
            server
        );
    }
    for server in &report.missing {
        tracing::warn!(
            "MCP server '{}' is configured for OAuth but has no stored token; run `wf mcp login {}`",
            server,
            server
        );
    }
    if !report.injected.is_empty() {
        tracing::info!(servers = ?report.injected, "injected MCP OAuth bearer headers");
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use wf_config::mcp_oauth::{save_token_store, McpOAuthToken, McpOAuthTokenStore};

    fn write_json(path: &std::path::Path, content: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }

    fn oauth_server_json(token_endpoint: &str) -> String {
        format!(
            r#"{{
                "servers": {{
                    "remote": {{
                        "authorization_endpoint": "http://127.0.0.1:9/authorize",
                        "token_endpoint": "{token_endpoint}",
                        "client_id": "cid",
                        "resource": "https://mcp.example.com/mcp"
                    }}
                }}
            }}"#
        )
    }

    #[tokio::test]
    async fn apply_mcp_oauth_injects_valid_stored_token() {
        let settings_dir = tempfile::tempdir().unwrap();
        let settings_text = r#"{
            "mcpServers": {
                "remote": { "type": "streamable-http", "url": "https://mcp.example.com/mcp" }
            }
        }"#;
        write_json(
            &settings_dir.path().join("mcp-settings.json"),
            settings_text,
        );
        write_json(
            &settings_dir.path().join("mcp-oauth.json"),
            &oauth_server_json("http://127.0.0.1:9/token"),
        );
        let mut store = McpOAuthTokenStore::default();
        store.tokens.insert(
            "remote".to_string(),
            McpOAuthToken {
                access_token: "valid-token".to_string(),
                refresh_token: None,
                token_type: Some("Bearer".to_string()),
                expires_at_ms: Some(wf_common::now() + 3_600_000),
                scope: None,
            },
        );
        save_token_store(&settings_dir.path().join("mcp-oauth-tokens.json"), &store).unwrap();

        let config = McpRuntimeConfig {
            settings_dir: Some(settings_dir.path().to_path_buf()),
            project_root: None,
        };
        let mut settings = wf_config::mcp::try_load_and_merge_mcp_settings(
            config.settings_dir.as_deref(),
            config.project_root.as_deref(),
        );
        apply_mcp_oauth(&mut settings, &config).await;

        let wf_types::tool::mcp_connection::McpServerConfig::StreamableHttp(http) =
            &settings.mcp_servers["remote"]
        else {
            panic!("remote stays streamable-http");
        };
        assert_eq!(
            http.headers
                .as_ref()
                .and_then(|headers| headers.get("Authorization")),
            Some(&serde_json::Value::String("Bearer valid-token".to_string()))
        );
    }

    #[tokio::test]
    async fn apply_mcp_oauth_leaves_headers_untouched_when_refresh_fails() {
        let settings_dir = tempfile::tempdir().unwrap();
        let settings_text = r#"{
            "mcpServers": {
                "remote": {
                    "type": "streamable-http",
                    "url": "https://mcp.example.com/mcp",
                    "headers": { "Authorization": "Bearer static", "X-Keep": "1" }
                }
            }
        }"#;
        write_json(
            &settings_dir.path().join("mcp-settings.json"),
            settings_text,
        );
        write_json(
            &settings_dir.path().join("mcp-oauth.json"),
            &oauth_server_json("http://127.0.0.1:9/token"),
        );
        let store_path = settings_dir.path().join("mcp-oauth-tokens.json");
        let mut store = McpOAuthTokenStore::default();
        store.tokens.insert(
            "remote".to_string(),
            McpOAuthToken {
                access_token: "stale-token".to_string(),
                refresh_token: Some("refresh".to_string()),
                token_type: None,
                expires_at_ms: Some(1),
                scope: None,
            },
        );
        save_token_store(&store_path, &store).unwrap();

        let config = McpRuntimeConfig {
            settings_dir: Some(settings_dir.path().to_path_buf()),
            project_root: None,
        };
        let mut settings = wf_config::mcp::try_load_and_merge_mcp_settings(
            config.settings_dir.as_deref(),
            config.project_root.as_deref(),
        );
        apply_mcp_oauth(&mut settings, &config).await;

        let wf_types::tool::mcp_connection::McpServerConfig::StreamableHttp(http) =
            &settings.mcp_servers["remote"]
        else {
            panic!("remote stays streamable-http");
        };
        let headers = http.headers.as_ref().unwrap();
        assert_eq!(
            headers.get("Authorization"),
            Some(&serde_json::Value::String("Bearer static".to_string()))
        );
        assert_eq!(
            headers.get("X-Keep"),
            Some(&serde_json::Value::String("1".to_string()))
        );
        let after = load_token_store(&store_path).unwrap();
        assert_eq!(after, store, "failed refresh keeps the stored token");
    }
}
