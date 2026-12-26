//! Local `wf mcp` handlers: OAuth 2.1 login/status/logout for MCP servers.
//!
//! These commands operate on local settings files and tokens only; they never
//! contact a `wf-server` instance. Login runs the Authorization Code + PKCE
//! flow against the provider configured in `mcp-oauth.json` and stores the
//! resulting token in the shared token store consumed by the runtime.

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::time::Duration;

use serde_json::json;
use wf_config::mcp_oauth::{
    bind_loopback_callback, build_authorize_url, default_oauth_http_client,
    exchange_authorization_code, get_token_store_path, load_and_merge_mcp_oauth_settings,
    load_token_store, new_pkce_pair, save_token_store, validate_mcp_oauth_server,
    wait_loopback_callback, McpOAuthTokenStore,
};
use wf_config::ConfigError;

use crate::args::{Cli, McpSub};
use crate::cmd::render::render_envelope;
use crate::error::{CliError, CliResult};
use crate::output::OutputEnvelope;

const SETTINGS_DIR_ENV: &str = "WF_SETTINGS_DIR";

/// Dispatch a `wf mcp` subcommand.
pub async fn run(cli: &Cli, sub: &McpSub) -> CliResult<()> {
    match sub {
        McpSub::Login {
            server,
            settings_dir,
            project_root,
            no_browser,
            no_loopback,
            timeout_secs,
        } => {
            login(
                cli,
                server,
                settings_dir.clone(),
                project_root.clone(),
                *no_browser,
                *no_loopback,
                *timeout_secs,
            )
            .await
        }
        McpSub::Status {
            settings_dir,
            project_root,
        } => status(cli, settings_dir.clone(), project_root.clone()),
        McpSub::Logout {
            server,
            settings_dir,
            project_root,
        } => logout(cli, server, settings_dir.clone(), project_root.clone()),
    }
}

/// Resolve the settings directory: explicit flag, then `WF_SETTINGS_DIR`,
/// then the user config directory (`~/.config/wf`). Returns `None` when no
/// global layer is available; the project layer still applies in that case.
fn resolve_settings_dir(flag: Option<PathBuf>) -> Option<PathBuf> {
    flag.or_else(|| {
        std::env::var_os(SETTINGS_DIR_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    })
    .or_else(wf_config::file_layer::user_config_dir)
}

/// Resolve the project root: explicit flag, then the global `--directory`
/// option, then the process working directory.
fn resolve_project_root(flag: Option<PathBuf>, cli: &Cli) -> Option<PathBuf> {
    flag.or_else(|| cli.directory.clone())
        .or_else(|| std::env::current_dir().ok())
}

fn config_error(err: ConfigError) -> CliError {
    match err {
        ConfigError::Validation(message) | ConfigError::Parse(message) => {
            CliError::Configuration(message)
        }
        other => CliError::Business(other.to_string()),
    }
}

fn display_error(err: impl Display) -> CliError {
    CliError::Business(err.to_string())
}

/// Token store location plus whether it lives in the project `.wf/meta` dir.
fn token_store_location(
    settings_dir: Option<&Path>,
    project_root: Option<&Path>,
) -> CliResult<(PathBuf, Option<PathBuf>)> {
    let path = get_token_store_path(settings_dir, project_root).ok_or_else(|| {
        CliError::Configuration(
            "cannot determine the MCP OAuth token store path: pass --settings-dir or --project-root"
                .to_string(),
        )
    })?;
    let project_meta = if settings_dir.is_none() {
        project_root.map(Path::to_path_buf)
    } else {
        None
    };
    Ok((path, project_meta))
}

async fn login(
    cli: &Cli,
    server: &str,
    settings_dir: Option<PathBuf>,
    project_root: Option<PathBuf>,
    no_browser: bool,
    no_loopback: bool,
    timeout_secs: u64,
) -> CliResult<()> {
    let settings_dir = resolve_settings_dir(settings_dir);
    let project_root = resolve_project_root(project_root, cli);
    let oauth = load_and_merge_mcp_oauth_settings(settings_dir.as_deref(), project_root.as_deref());
    let server_config = oauth.servers.get(server).ok_or_else(|| {
        CliError::Configuration(format!(
            "MCP server '{server}' has no OAuth configuration; add it to mcp-oauth.json first"
        ))
    })?;
    validate_mcp_oauth_server(server, server_config).map_err(config_error)?;

    let (token_store_path, project_meta_root) =
        token_store_location(settings_dir.as_deref(), project_root.as_deref())?;

    let (code_verifier, code_challenge) = new_pkce_pair();
    let state = wf_common::generate_id();

    let (listener, redirect_uri) = if no_loopback {
        (None, server_config.effective_redirect_uri())
    } else {
        let callback = bind_loopback_callback(&server_config.effective_redirect_uri())
            .await
            .map_err(config_error)?;
        (Some(callback.listener), callback.redirect_uri)
    };

    let authorize_url = build_authorize_url(server_config, &redirect_uri, &state, &code_challenge)
        .map_err(config_error)?;

    eprintln!("Authorize '{server}' by opening this URL:\n{authorize_url}\n");
    if !no_browser && !open_browser(&authorize_url) {
        eprintln!("Could not launch a browser; open the URL manually.");
    }

    let code = if let Some(listener) = listener {
        eprintln!("Waiting up to {timeout_secs}s for the callback on {redirect_uri} ...");
        wait_loopback_callback(listener, &state, Duration::from_secs(timeout_secs))
            .await
            .map_err(config_error)?
    } else {
        eprintln!("Paste the full redirect URL (or the authorization code) and press Enter:");
        let pasted = spawn_blocking_line().await?;
        extract_code_from_paste(&pasted, &state)?
    };

    let client = default_oauth_http_client().map_err(config_error)?;
    let token = exchange_authorization_code(
        &client,
        server,
        server_config,
        &code,
        &code_verifier,
        &redirect_uri,
        wf_common::now(),
    )
    .await
    .map_err(display_error)?;

    if let Some(root) = project_meta_root.as_deref() {
        wf_config::layout::ensure_project_wf_volatile_dirs(root).map_err(CliError::Io)?;
    }
    let mut store = load_token_store(&token_store_path).map_err(config_error)?;
    store.tokens.insert(server.to_string(), token.clone());
    save_token_store(&token_store_path, &store).map_err(config_error)?;

    let data = json!({
        "server": server,
        "token_store": token_store_path.to_string_lossy(),
        "token_type": token.token_type,
        "scope": token.scope,
        "expires_at_ms": token.expires_at_ms,
        "has_refresh_token": token.refresh_token.is_some(),
    });
    render_envelope(
        cli.output,
        OutputEnvelope::success("mcp-oauth-login", data).with_entity(server.to_string()),
    )
}

fn status(
    cli: &Cli,
    settings_dir: Option<PathBuf>,
    project_root: Option<PathBuf>,
) -> CliResult<()> {
    let settings_dir = resolve_settings_dir(settings_dir);
    let project_root = resolve_project_root(project_root, cli);
    let oauth = load_and_merge_mcp_oauth_settings(settings_dir.as_deref(), project_root.as_deref());
    let store_path = get_token_store_path(settings_dir.as_deref(), project_root.as_deref());
    let store = match store_path.as_deref() {
        Some(path) => load_token_store(path).map_err(config_error)?,
        None => McpOAuthTokenStore::default(),
    };
    let now_ms = wf_common::now();
    let leeway_ms = wf_config::mcp_oauth::DEFAULT_TOKEN_LEEWAY_MS;

    let mut names: Vec<String> = oauth.servers.keys().cloned().collect();
    for name in store.tokens.keys() {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    names.sort();

    let entries: Vec<serde_json::Value> = names
        .into_iter()
        .map(|name| {
            let configured = oauth.servers.contains_key(&name);
            let token = store.tokens.get(&name);
            let token_state = match token {
                None => "missing",
                Some(token) if token.is_expired(now_ms, leeway_ms) => "expired",
                Some(_) => "valid",
            };
            json!({
                "server": name,
                "configured": configured,
                "token_state": token_state,
                "token_type": token.and_then(|t| t.token_type.clone()),
                "scope": token.and_then(|t| t.scope.clone()),
                "expires_at_ms": token.and_then(|t| t.expires_at_ms),
                "has_refresh_token": token.and_then(|t| t.refresh_token.as_ref()).is_some(),
            })
        })
        .collect();

    let data = json!({
        "settings_dir": settings_dir.map(|p| p.to_string_lossy().to_string()),
        "project_root": project_root.map(|p| p.to_string_lossy().to_string()),
        "token_store": store_path.map(|p| p.to_string_lossy().to_string()),
        "servers": entries,
    });
    render_envelope(
        cli.output,
        OutputEnvelope::success("mcp-oauth-status", data),
    )
}

fn logout(
    cli: &Cli,
    server: &str,
    settings_dir: Option<PathBuf>,
    project_root: Option<PathBuf>,
) -> CliResult<()> {
    let settings_dir = resolve_settings_dir(settings_dir);
    let project_root = resolve_project_root(project_root, cli);
    let (token_store_path, _) =
        token_store_location(settings_dir.as_deref(), project_root.as_deref())?;
    let mut store = load_token_store(&token_store_path).map_err(config_error)?;
    let removed = store.tokens.remove(server).is_some();
    if removed {
        save_token_store(&token_store_path, &store).map_err(config_error)?;
    } else {
        return Err(CliError::Configuration(format!(
            "no stored OAuth token for MCP server '{server}'"
        )));
    }
    let data = json!({
        "server": server,
        "removed": removed,
        "token_store": token_store_path.to_string_lossy(),
    });
    render_envelope(
        cli.output,
        OutputEnvelope::success("mcp-oauth-logout", data).with_entity(server.to_string()),
    )
}

/// Parse a pasted redirect URL (or raw code) from manual (no-loopback) login.
fn extract_code_from_paste(pasted: &str, expected_state: &str) -> CliResult<String> {
    let trimmed = pasted.trim();
    if trimmed.is_empty() {
        return Err(CliError::Arguments(
            "empty authorization response; expected a redirect URL or code".to_string(),
        ));
    }
    if !trimmed.contains("code=") && !trimmed.contains("state=") && !trimmed.contains("://") {
        return Ok(trimmed.to_string());
    }
    let url = url::Url::parse(trimmed)
        .map_err(|e| CliError::Arguments(format!("invalid redirect URL: {e}")))?;
    let mut code: Option<String> = None;
    let mut state: Option<String> = None;
    let mut error: Option<String> = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "code" => code = Some(value.into_owned()),
            "state" => state = Some(value.into_owned()),
            "error" => error = Some(value.into_owned()),
            _ => {}
        }
    }
    if let Some(error) = error {
        return Err(CliError::Business(format!(
            "authorization provider returned error: {error}"
        )));
    }
    if let Some(state) = state {
        if state != expected_state {
            return Err(CliError::Business(
                "authorization callback state mismatch; restart `wf mcp login`".to_string(),
            ));
        }
    }
    code.filter(|value| !value.is_empty()).ok_or_else(|| {
        CliError::Arguments("redirect URL does not contain an authorization code".to_string())
    })
}

/// Read one line from stdin on a blocking thread.
async fn spawn_blocking_line() -> CliResult<String> {
    tokio::task::spawn_blocking(|| {
        use std::io::BufRead;
        let stdin = std::io::stdin();
        let mut line = String::new();
        stdin.lock().read_line(&mut line).map(|_| line)
    })
    .await
    .map_err(|e| CliError::Internal(format!("failed to read prompt input: {e}")))?
    .map_err(CliError::Io)
}

/// Best-effort browser launch; returns false when no launcher could be spawned.
fn open_browser(url: &str) -> bool {
    let mut command = if cfg!(target_os = "macos") {
        let mut cmd = ProcessCommand::new("open");
        cmd.arg(url);
        cmd
    } else if cfg!(target_os = "windows") {
        let mut cmd = ProcessCommand::new("cmd");
        cmd.args(["/C", "start", ""]).arg(url);
        cmd
    } else {
        let mut cmd = ProcessCommand::new("xdg-open");
        cmd.arg(url);
        cmd
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}
#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn paste_parser_accepts_redirect_url_and_rejects_state_mismatch() {
        let url = "http://127.0.0.1:8123/callback?code=abc123&state=expected-state";
        let code = extract_code_from_paste(url, "expected-state").expect("extract code");
        assert_eq!(code, "abc123");

        let mismatch = extract_code_from_paste(url, "other-state");
        assert!(matches!(mismatch, Err(CliError::Business(_))));

        let raw =
            extract_code_from_paste("  raw-code-value\n", "expected-state").expect("raw code");
        assert_eq!(raw, "raw-code-value");

        let error = extract_code_from_paste(
            "http://127.0.0.1:8123/callback?error=access_denied&state=expected-state",
            "expected-state",
        );
        assert!(matches!(error, Err(CliError::Business(_))));
    }

    #[test]
    fn cli_parses_mcp_subcommands() {
        let cli = Cli::try_parse_from([
            "wf",
            "mcp",
            "login",
            "linear",
            "--no-loopback",
            "--no-browser",
            "--timeout-secs",
            "5",
        ])
        .expect("parse mcp login");
        match cli.command {
            Some(crate::Command::Mcp {
                sub:
                    crate::args::McpSub::Login {
                        server,
                        no_loopback,
                        no_browser,
                        timeout_secs,
                        ..
                    },
            }) => {
                assert_eq!(server, "linear");
                assert!(no_loopback);
                assert!(no_browser);
                assert_eq!(timeout_secs, 5);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = Cli::try_parse_from(["wf", "mcp", "status"]).expect("parse mcp status");
        assert!(matches!(
            cli.command,
            Some(crate::Command::Mcp {
                sub: crate::args::McpSub::Status { .. }
            })
        ));

        let cli = Cli::try_parse_from(["wf", "mcp", "logout", "linear"]).expect("parse mcp logout");
        assert!(matches!(
            cli.command,
            Some(crate::Command::Mcp {
                sub: crate::args::McpSub::Logout { .. }
            })
        ));
    }
}
