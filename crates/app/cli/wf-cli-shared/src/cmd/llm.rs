use std::io::IsTerminal;
use std::path::Path;

use wf_client::WfClient;

use crate::args::{
    Cli, LlmAuthSub, LlmProbeSub, LlmProfileSub, LlmProviderSub, LlmProxySub, LlmTemplateSub,
};
use crate::cmd::render::render_envelope;
use crate::connection::ClientHandle;
use crate::error::{CliError, CliResult};
use crate::output::OutputEnvelope;

pub async fn run(cli: &Cli, sub: &LlmProfileSub) -> CliResult<()> {
    let handle = ClientHandle::from_cli(cli).await?;
    let client = handle.client();

    match sub {
        LlmProfileSub::List => {
            let data: serde_json::Value = client.get_json("/api/v1/llm/profiles").await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("llm-profile-list", data),
            )
        }
        LlmProfileSub::Show { id } => {
            let data: serde_json::Value = client
                .get_json(&format!("/api/v1/llm/profiles/{id}"))
                .await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("llm-profile-show", data).with_entity(id.clone()),
            )
        }
        LlmProfileSub::Create { file } => {
            let profile = load_profile_json(Path::new(file))?;
            let id = profile
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            client
                .post_json::<_, serde_json::Value>("/api/v1/llm/profiles", &profile)
                .await?;
            let data = serde_json::json!({"id": id, "created": true});
            render_envelope(
                cli.output,
                OutputEnvelope::success("llm-profile-create", data).with_entity(id),
            )
        }
        LlmProfileSub::Update { id, file } => {
            let mut profile = load_profile_json(Path::new(file))?;
            if let Some(obj) = profile.as_object_mut() {
                obj.insert("id".to_string(), id.clone().into());
            }
            let data: serde_json::Value = client
                .put_json(&format!("/api/v1/llm/profiles/{id}"), &profile)
                .await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("llm-profile-update", data).with_entity(id.clone()),
            )
        }
        LlmProfileSub::Delete { id } => {
            client
                .delete_json::<serde_json::Value>(&format!("/api/v1/llm/profiles/{id}"))
                .await?;
            let data = serde_json::json!({"deleted": id});
            render_envelope(
                cli.output,
                OutputEnvelope::success("llm-profile-delete", data).with_entity(id.clone()),
            )
        }
        LlmProfileSub::Validate { file } => {
            let profile = load_profile_json(Path::new(file))?;
            let data: serde_json::Value = client
                .post_json("/api/v1/llm/profiles/validate", &profile)
                .await?;
            let envelope = OutputEnvelope::success("llm-profile-validate", data);
            render_envelope(cli.output, envelope)
        }
        LlmProfileSub::Default { set } => {
            if let Some(id) = set {
                client
                    .post_json::<_, serde_json::Value>(
                        &format!("/api/v1/llm/profiles/{id}/default"),
                        &serde_json::json!({}),
                    )
                    .await?;
                let data = serde_json::json!({"default": id});
                render_envelope(
                    cli.output,
                    OutputEnvelope::success("llm-profile-default-set", data)
                        .with_entity(id.clone()),
                )
            } else {
                let data: serde_json::Value =
                    client.get_json("/api/v1/llm/profiles/default").await?;
                render_envelope(
                    cli.output,
                    OutputEnvelope::success("llm-profile-default", data),
                )
            }
        }
        LlmProfileSub::Template { sub } => match sub {
            LlmTemplateSub::List {
                kind,
                category,
                tags,
                author,
            } => {
                let templates: serde_json::Value =
                    client.get_json("/api/v1/llm/profile-templates").await?;
                let items = templates.as_array().cloned().unwrap_or_default();
                let filtered: Vec<_> = items
                    .into_iter()
                    .filter(|t| {
                        let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let description =
                            t.get("description").and_then(|v| v.as_str()).unwrap_or("");
                        if let Some(k) = kind {
                            let k_lower = k.to_lowercase();
                            let format = t
                                .get("profile")
                                .and_then(|p| p.get("format"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            if !name.to_lowercase().contains(&k_lower)
                                && !description.to_lowercase().contains(&k_lower)
                                && !format.to_lowercase().contains(&k_lower)
                            {
                                return false;
                            }
                        }
                        if let Some(cat) = category {
                            if !description.to_lowercase().contains(&cat.to_lowercase())
                                && !name.to_lowercase().contains(&cat.to_lowercase())
                            {
                                return false;
                            }
                        }
                        if let Some(tgs) = tags {
                            let wanted: Vec<String> = tgs
                                .split(',')
                                .map(|v| v.trim().to_lowercase())
                                .filter(|v| !v.is_empty())
                                .collect();
                            if !wanted.is_empty() {
                                let hay = format!("{name} {description}").to_lowercase();
                                if !wanted.iter().any(|w| hay.contains(w)) {
                                    return false;
                                }
                            }
                        }
                        if let Some(a) = author {
                            if !description.to_lowercase().contains(&a.to_lowercase())
                                && !name.to_lowercase().contains(&a.to_lowercase())
                            {
                                return false;
                            }
                        }
                        true
                    })
                    .collect();
                let data = serde_json::Value::Array(filtered);
                render_envelope(
                    cli.output,
                    OutputEnvelope::success("llm-profile-template-list", data),
                )
            }
        },
        LlmProfileSub::Export { id, file } => {
            let value: serde_json::Value = client
                .get_json(&format!("/api/v1/llm/profiles/{id}/export"))
                .await?;
            if cli.output == crate::output::OutputFormat::Text {
                eprintln!("warning: api_key masked as ***HIDDEN***");
            }
            if let Some(path) = file {
                std::fs::write(path, serde_json::to_string_pretty(&value)?)
                    .map_err(|e| CliError::Configuration(format!("write failed: {e}")))?;
                let data = serde_json::json!({"exported": id, "output": path, "masked": true});
                render_envelope(
                    cli.output,
                    OutputEnvelope::success("llm-profile-export", data).with_entity(id.clone()),
                )
            } else {
                render_envelope(
                    cli.output,
                    OutputEnvelope::success("llm-profile-export", value).with_entity(id.clone()),
                )
            }
        }
        LlmProfileSub::Import { file } => {
            let content = std::fs::read_to_string(file)
                .map_err(|e| CliError::Configuration(format!("read failed: {e}")))?;
            let body = serde_json::json!({"json": content});
            let id: String = client
                .post_json("/api/v1/llm/profiles/import", &body)
                .await?;
            let data = serde_json::json!({"imported": id});
            render_envelope(
                cli.output,
                OutputEnvelope::success("llm-profile-import", data).with_entity(id),
            )
        }
    }
}

fn load_profile_json(path: &Path) -> CliResult<serde_json::Value> {
    let content = std::fs::read_to_string(path).map_err(|e| {
        CliError::Configuration(format!("read file {} failed: {e}", path.display()))
    })?;
    serde_json::from_str(&content).map_err(|e| {
        CliError::Arguments(format!("invalid profile JSON in {}: {e}", path.display()))
    })
}

/// Run an `llm-provider` subcommand: list definitions, show one
/// definition, or list its discovered models.
pub async fn run_provider(cli: &Cli, sub: &LlmProviderSub) -> CliResult<()> {
    let handle = ClientHandle::from_cli(cli).await?;
    let client = handle.client();

    match sub {
        LlmProviderSub::List => {
            let data: serde_json::Value = client.get_json("/api/v1/llm/providers").await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("llm-provider-list", data),
            )
        }
        LlmProviderSub::Show { id } => {
            let data: serde_json::Value = client
                .get_json(&format!("/api/v1/llm/providers/{id}"))
                .await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("llm-provider-show", data).with_entity(id.clone()),
            )
        }
        LlmProviderSub::Models { id } => {
            let data: serde_json::Value = client
                .get_json(&format!("/api/v1/llm/providers/{id}/models"))
                .await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("llm-provider-models", data).with_entity(id.clone()),
            )
        }
    }
}


/// Run an `llm-probe` subcommand: one case, a model matrix, or a model list.
///
/// Exit codes stay inside the shared sysexits contract: a failing assertion
/// is a business failure (`EX_DATAERR`) so a CI step can gate on it, while an
/// unreachable server stays `EX_UNAVAILABLE`.
pub async fn run_probe(cli: &Cli, sub: &LlmProbeSub) -> CliResult<()> {
    let handle = ClientHandle::from_cli(cli).await?;
    let client = handle.client();

    match sub {
        LlmProbeSub::Run {
            file,
            model,
            assertion,
            out,
        } => {
            let mut case = load_json_file(Path::new(file), "case")?;
            if let Some(model) = model {
                case["target"]["model"] = serde_json::json!(model);
            }
            if !assertion.is_empty() {
                let list = case
                    .get_mut("asserts")
                    .and_then(|value| value.as_array_mut());
                match list {
                    Some(list) => {
                        for line in assertion {
                            list.push(serde_json::json!(line));
                        }
                    }
                    None => {
                        case["asserts"] = serde_json::json!(assertion);
                    }
                }
            }
            let data: serde_json::Value = client
                .post_json("/api/v1/llm/probe/run", &case)
                .await?;
            write_report(out.as_deref(), &data)?;
            let verdict = verdict_of(&data);
            render_envelope(cli.output, OutputEnvelope::success("llm-probe-run", data))?;
            require_verdict(verdict)
        }
        LlmProbeSub::Batch {
            file,
            models,
            concurrency,
            out,
        } => {
            let raw = load_json_file(Path::new(file), "batch")?;
            let mut body = if raw.get("case").is_some() {
                raw
            } else {
                serde_json::json!({ "case": raw })
            };
            if let Some(models) = models {
                let list: Vec<&str> = models
                    .split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .collect();
                body["matrix"]["models"] = serde_json::json!(list);
            }
            if let Some(concurrency) = concurrency {
                body["concurrency"] = serde_json::json!(concurrency);
            }
            let data: serde_json::Value = client
                .post_json("/api/v1/llm/probe/batch", &body)
                .await?;
            write_report(out.as_deref(), &data)?;
            let failed = data
                .get("summary")
                .and_then(|summary| summary.get("failed"))
                .and_then(|value| value.as_u64())
                .unwrap_or(0);
            render_envelope(cli.output, OutputEnvelope::success("llm-probe-batch", data))?;
            if failed == 0 {
                Ok(())
            } else {
                Err(CliError::Business(format!("{failed} run(s) failed")))
            }
        }
        LlmProbeSub::Models {
            url,
            profile,
            key,
            path,
            header,
            json_path,
            out,
        } => {
            let mut headers = serde_json::Map::new();
            for raw in header {
                let Some((name, value)) = raw.split_once(':') else {
                    return Err(CliError::Arguments(format!(
                        "header '{raw}' must be 'name: value'"
                    )));
                };
                headers.insert(
                    name.trim().to_string(),
                    serde_json::json!(value.trim()),
                );
            }
            let mut body = serde_json::json!({
                "profile_id": profile,
                "base_url": url,
                "api_key": key,
                "path": path,
                "json_path": json_path,
                "headers": headers,
            });
            // Drop nulls so the server sees the same shape a client would send.
            if let Some(map) = body.as_object_mut() {
                map.retain(|_, value| !value.is_null());
            }
            let data: serde_json::Value = client
                .post_json("/api/v1/llm/probe/models", &body)
                .await?;
            write_report(out.as_deref(), &data)?;
            render_envelope(cli.output, OutputEnvelope::success("llm-probe-models", data))
        }
    }
}

fn verdict_of(data: &serde_json::Value) -> String {
    data.get("verdict")
        .and_then(|value| value.as_str())
        .unwrap_or("failed")
        .to_string()
}

fn require_verdict(verdict: String) -> CliResult<()> {
    match verdict.as_str() {
        "passed" | "observed" => Ok(()),
        other => Err(CliError::Business(format!("probe verdict: {other}"))),
    }
}

fn load_json_file(path: &Path, kind: &str) -> CliResult<serde_json::Value> {
    let content = std::fs::read_to_string(path).map_err(|e| {
        CliError::Configuration(format!("read {kind} file {} failed: {e}", path.display()))
    })?;
    serde_json::from_str(&content).map_err(|e| {
        CliError::Arguments(format!("invalid {kind} JSON in {}: {e}", path.display()))
    })
}

fn write_report(out: Option<&str>, data: &serde_json::Value) -> CliResult<()> {
    let Some(path) = out else {
        return Ok(());
    };
    let text = serde_json::to_string_pretty(data)
        .map_err(|e| CliError::Internal(format!("serialize report failed: {e}")))?;
    std::fs::write(path, text)
        .map_err(|e| CliError::Configuration(format!("write report {path} failed: {e}")))
}

/// Run an `llm auth` subcommand: login (drives the host session state
/// machine over HTTP), logout, or status.
pub async fn run_auth(cli: &Cli, sub: &LlmAuthSub) -> CliResult<()> {
    let handle = ClientHandle::from_cli(cli).await?;
    let client = handle.client();

    match sub {
        LlmAuthSub::Login { provider } => match provider {
            Some(provider_id) => drive_login(cli, client, provider_id).await,
            None => {
                let data: serde_json::Value = client.get_json("/api/v1/llm/auth").await?;
                render_envelope(
                    cli.output,
                    OutputEnvelope::success("llm-auth-login-options", data),
                )
            }
        },
        LlmAuthSub::Logout { provider } => {
            client
                .post_json::<_, serde_json::Value>(
                    "/api/v1/llm/auth/logout",
                    &serde_json::json!({"provider_id": provider}),
                )
                .await?;
            let data = serde_json::json!({"logged_out": provider});
            render_envelope(
                cli.output,
                OutputEnvelope::success("llm-auth-logout", data).with_entity(provider.clone()),
            )
        }
        LlmAuthSub::Status => {
            let data: serde_json::Value = client.get_json("/api/v1/llm/auth").await?;
            render_envelope(cli.output, OutputEnvelope::success("llm-auth-status", data))
        }
    }
}

/// Run a proxy credential subcommand: passwords never appear in output.
/// A missing password flag reads one line from stdin so secrets stay out
/// of shell history and process lists.
pub async fn run_proxy(cli: &Cli, sub: &LlmProxySub) -> CliResult<()> {
    let handle = ClientHandle::from_cli(cli).await?;
    let client = handle.client();
    match sub {
        LlmProxySub::Set {
            route,
            username,
            password,
        } => {
            let password = match password.clone() {
                Some(password) => password,
                None => read_proxy_password()?,
            };
            client
                .post_json::<_, serde_json::Value>(
                    "/api/v1/llm/proxy-credentials",
                    &serde_json::json!({
                        "route": route,
                        "username": username,
                        "password": password,
                    }),
                )
                .await?;
            let data = serde_json::json!({"stored": route});
            render_envelope(
                cli.output,
                OutputEnvelope::success("llm-proxy-set", data).with_entity(route.clone()),
            )
        }
        LlmProxySub::Delete { route } => {
            let encoded: String = url_encode_route(route);
            client
                .delete_json::<serde_json::Value>(&format!(
                    "/api/v1/llm/proxy-credentials/{encoded}"
                ))
                .await?;
            let data = serde_json::json!({"deleted": route});
            render_envelope(
                cli.output,
                OutputEnvelope::success("llm-proxy-delete", data).with_entity(route.clone()),
            )
        }
        LlmProxySub::Status => {
            let data: serde_json::Value = client.get_json("/api/v1/llm/proxy-credentials").await?;
            render_envelope(
                cli.output,
                OutputEnvelope::success("llm-proxy-status", data),
            )
        }
    }
}

fn read_proxy_password() -> CliResult<String> {
    use std::io::{self, BufRead};
    let stdin = io::stdin();
    let mut line = String::new();
    stdin
        .lock()
        .read_line(&mut line)
        .map_err(|e| CliError::Configuration(format!("read password failed: {e}")))?;
    let password = line.trim_end_matches(['\r', '\n']).to_string();
    if password.is_empty() {
        return Err(CliError::Configuration(
            "proxy password must not be empty".to_string(),
        ));
    }
    Ok(password)
}

fn url_encode_route(route: &str) -> String {
    let mut out = String::with_capacity(route.len());
    for b in route.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Default seconds between login polls when the server does not advertise
/// an interval (RFC 8628 default).
const LOGIN_POLL_FALLBACK_SECS: u64 = 5;

/// Drive one login session to completion: render challenge events, poll
/// while the flow waits on an external event, and submit collected input.
/// Text mode renders human-readable progress on stderr; JSON mode emits
/// every state verbatim on stdout for headless callers.
async fn drive_login(cli: &Cli, client: &WfClient, provider_id: &str) -> CliResult<()> {
    let started: serde_json::Value = client
        .post_json(
            "/api/v1/llm/auth/login",
            &serde_json::json!({"provider_id": provider_id}),
        )
        .await?;
    let session_id = started
        .get("session_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CliError::Configuration("login response missing session_id".to_string()))?
        .to_string();
    let mut state = started
        .get("state")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let mut poll_secs = LOGIN_POLL_FALLBACK_SECS;

    loop {
        emit_state(cli, &state);
        let kind = state
            .as_object()
            .and_then(|obj| obj.keys().next().cloned())
            .unwrap_or_default();
        match kind.as_str() {
            "Completed" => {
                let data = serde_json::json!({
                    "provider": provider_id,
                    "session_id": session_id,
                    "state": state,
                });
                return render_envelope(
                    cli.output,
                    OutputEnvelope::success("llm-auth-login", data).with_entity(provider_id),
                );
            }
            "Failed" => {
                let error = state
                    .get("Failed")
                    .and_then(|f| f.get("error"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("login failed")
                    .to_string();
                return Err(CliError::Business(format!(
                    "login for '{provider_id}' failed: {error}"
                )));
            }
            "AwaitingInput" => {
                let prompt = state
                    .get("AwaitingInput")
                    .and_then(|a| a.get("prompt"))
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                let input = collect_prompt(&prompt)?;
                state = client
                    .post_json(
                        &format!("/api/v1/llm/auth/login/{session_id}/submit"),
                        &serde_json::json!({"input": input}),
                    )
                    .await?;
            }
            // Challenge and Pending both wait on an external event; poll.
            _ => {
                if let Some(secs) = device_interval_secs(&state) {
                    poll_secs = secs;
                }
                tokio::time::sleep(std::time::Duration::from_secs(poll_secs)).await;
                state = client
                    .get_json(&format!("/api/v1/llm/auth/login/{session_id}"))
                    .await?;
            }
        }
    }
}

/// Emit one login state: raw JSON in JSON mode, rendered events on stderr
/// in text mode (stdout stays reserved for the final envelope).
fn emit_state(cli: &Cli, state: &serde_json::Value) {
    if cli.output == crate::output::OutputFormat::Json {
        println!("{}", serde_json::to_string(state).unwrap_or_default());
        return;
    }
    let Some(events) = state
        .get("Challenge")
        .or_else(|| state.get("Pending"))
        .or_else(|| state.get("AwaitingInput"))
        .or_else(|| state.get("Failed"))
        .and_then(|s| s.get("events"))
        .and_then(|e| e.as_array())
    else {
        return;
    };
    for event in events {
        let Some(kind) = event.as_object().and_then(|obj| obj.keys().next().cloned()) else {
            continue;
        };
        let body = event.get(&kind).cloned().unwrap_or(serde_json::Value::Null);
        match kind.as_str() {
            "AuthUrl" => {
                if let Some(url) = body.get("url").and_then(|v| v.as_str()) {
                    eprintln!("open this URL to authorize: {url}");
                }
                if let Some(hint) = body.get("instructions").and_then(|v| v.as_str()) {
                    eprintln!("{hint}");
                }
            }
            "DeviceCode" => {
                if let Some(uri) = body.get("verification_uri").and_then(|v| v.as_str()) {
                    eprintln!("visit: {uri}");
                }
                if let Some(code) = body.get("user_code").and_then(|v| v.as_str()) {
                    eprintln!("enter code: {code}");
                }
            }
            "Info" | "Progress" => {
                if let Some(message) = body.get("message").and_then(|v| v.as_str()) {
                    eprintln!("{message}");
                }
            }
            _ => {}
        }
    }
}

/// The device-flow poll interval advertised by the latest DeviceCode event.
fn device_interval_secs(state: &serde_json::Value) -> Option<u64> {
    let events = state
        .get("Challenge")
        .or_else(|| state.get("Pending"))
        .or_else(|| state.get("AwaitingInput"))
        .and_then(|s| s.get("events"))
        .and_then(|e| e.as_array())?;
    events.iter().rev().find_map(|event| {
        let body = event.get("DeviceCode")?;
        body.get("interval_seconds")?.as_u64()
    })
}

/// Read the answer to one prompt from stdin. Interactive hosts use the
/// terminal; non-interactive (piped) hosts read one line per prompt so
/// headless login flows (API key paste, PKCE callback URL, selection) can
/// be driven by upstream automation. Secrets should be piped, never passed
/// on the command line.
fn collect_prompt(prompt: &serde_json::Value) -> CliResult<String> {
    let kind = prompt
        .as_object()
        .and_then(|obj| obj.keys().next().cloned())
        .unwrap_or_else(|| "Text".to_string());
    let body = prompt
        .get(&kind)
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let message = body
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("input");
    // Headless (non-TTY) hosts drive prompts through piped stdin instead of
    // an interactive terminal. One input line is consumed per prompt.
    if !std::io::stdin().is_terminal() {
        let mut input = String::new();
        let bytes = std::io::stdin()
            .read_line(&mut input)
            .map_err(CliError::Io)?;
        if bytes == 0 {
            return Err(CliError::Configuration(
                "login needs input but stdin is closed; pipe one line per prompt".to_string(),
            ));
        }
        let line = input.trim_end_matches(['\n', '\r']).to_string();
        if kind == "Select" {
            let options = body
                .get("options")
                .and_then(|o| o.as_array())
                .cloned()
                .unwrap_or_default();
            if let Ok(choice) = line.trim().parse::<usize>() {
                let option = options
                    .get(choice.saturating_sub(1))
                    .ok_or_else(|| CliError::Arguments("selection out of range".to_string()))?;
                return option
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .ok_or_else(|| CliError::Arguments("selected option has no id".to_string()));
            }
        }
        let _ = message;
        return Ok(line);
    }
    match kind.as_str() {
        "Select" => {
            let options = body
                .get("options")
                .and_then(|o| o.as_array())
                .cloned()
                .unwrap_or_default();
            for (index, option) in options.iter().enumerate() {
                let label = option
                    .get("label")
                    .and_then(|v| v.as_str())
                    .unwrap_or("option");
                eprintln!("  [{}] {label}", index + 1);
            }
            eprint!("? {message} (number) ");
            let _ = std::io::Write::flush(&mut std::io::stderr());
            let mut input = String::new();
            std::io::stdin()
                .read_line(&mut input)
                .map_err(CliError::Io)?;
            let choice: usize = input
                .trim()
                .parse()
                .map_err(|_| CliError::Arguments("invalid selection".to_string()))?;
            let option = options
                .get(choice.saturating_sub(1))
                .ok_or_else(|| CliError::Arguments("selection out of range".to_string()))?;
            option
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .ok_or_else(|| CliError::Arguments("selected option has no id".to_string()))
        }
        _ => {
            eprint!("? {message} ");
            let _ = std::io::Write::flush(&mut std::io::stderr());
            let mut input = String::new();
            std::io::stdin()
                .read_line(&mut input)
                .map_err(CliError::Io)?;
            Ok(input.trim_end_matches(['\n', '\r']).to_string())
        }
    }
}
