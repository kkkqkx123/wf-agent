//! `wf update` handlers: local self-update check/apply/rollback/status.

use std::io::IsTerminal;

use serde_json::json;

use crate::args::{Cli, UpdateSub};
use crate::cmd::render::render_envelope;
use crate::error::{CliError, CliResult};
use crate::output::OutputEnvelope;
use crate::update::{
    self, current_platform, model::UpdateDecision, ApplyOptions, HttpReleaseTransport, StdUpdateFs,
    UpdateError, DEFAULT_PACKAGE_BASE_URL, PACKAGE_BASE_URL_ENV,
};

/// Dispatch a `wf update` subcommand.
pub async fn run(cli: &Cli, sub: &UpdateSub) -> CliResult<()> {
    match sub {
        UpdateSub::Check { version, base_url } => {
            check(cli, version.as_deref(), base_url.as_deref())
        }
        UpdateSub::Apply {
            version,
            base_url,
            allow_missing_checksum,
            yes,
        } => {
            apply_update(
                cli,
                version.as_deref(),
                base_url.as_deref(),
                *allow_missing_checksum,
                *yes,
            )
            .await
        }
        UpdateSub::Rollback => rollback(cli),
        UpdateSub::Status => status(cli),
    }
}

fn resolve_base_url(flag: Option<&str>) -> String {
    flag.map(str::to_string)
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            std::env::var(PACKAGE_BASE_URL_ENV)
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .unwrap_or_else(|| DEFAULT_PACKAGE_BASE_URL.to_string())
}

fn resolve_target(flag: Option<&str>) -> String {
    flag.map(str::to_string)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| update::CURRENT_VERSION.to_string())
}

fn map_update_error(err: UpdateError) -> CliError {
    match err {
        UpdateError::InvalidVersion(message) | UpdateError::UnsupportedPlatform(message) => {
            CliError::Arguments(message)
        }
        UpdateError::Transport(message) | UpdateError::NotFound(message) => {
            CliError::Unavailable(message)
        }
        UpdateError::Io(err) => CliError::Io(err),
        other => CliError::Business(other.to_string()),
    }
}

fn check(cli: &Cli, version: Option<&str>, base_url: Option<&str>) -> CliResult<()> {
    let platform = current_platform().map_err(map_update_error)?;
    let base_url = resolve_base_url(base_url);
    let target = resolve_target(version);
    let decision = UpdateDecision::evaluate(&target, &platform).map_err(map_update_error)?;
    let (kind, data) = match decision {
        UpdateDecision::UpToDate { current, target } => (
            "up-to-date",
            json!({
                "current": current.to_string(),
                "target": target.to_string(),
                "platform": platform,
                "base_url": base_url,
                "update_available": false,
            }),
        ),
        UpdateDecision::Available {
            current,
            target,
            asset,
        } => (
            "available",
            json!({
                "current": current.to_string(),
                "target": target.to_string(),
                "asset": asset,
                "asset_url": update::release_url(&base_url, &asset),
                "platform": platform,
                "base_url": base_url,
                "update_available": true,
            }),
        ),
        UpdateDecision::DowngradeRefused { current, target } => (
            "downgrade-refused",
            json!({
                "current": current.to_string(),
                "target": target.to_string(),
                "platform": platform,
                "base_url": base_url,
                "update_available": false,
                "message": "target version is older than the running version",
            }),
        ),
    };
    let mut data = data;
    if let Some(object) = data.as_object_mut() {
        object.insert("decision".to_string(), json!(kind));
    }
    render_envelope(cli.output, OutputEnvelope::success("update-check", data))
}

async fn apply_update(
    cli: &Cli,
    version: Option<&str>,
    base_url: Option<&str>,
    allow_missing_checksum: bool,
    yes: bool,
) -> CliResult<()> {
    let platform = current_platform().map_err(map_update_error)?;
    let base_url = resolve_base_url(base_url);
    let target = resolve_target(version);
    let decision = UpdateDecision::evaluate(&target, &platform).map_err(map_update_error)?;
    match &decision {
        UpdateDecision::UpToDate { current, target } => {
            let data = json!({
                "applied": false,
                "decision": "up-to-date",
                "current": current.to_string(),
                "target": target.to_string(),
            });
            return render_envelope(cli.output, OutputEnvelope::success("update-apply", data));
        }
        UpdateDecision::DowngradeRefused { current, target } => {
            return Err(CliError::Business(format!(
                "refusing to downgrade from {current} to {target}"
            )));
        }
        UpdateDecision::Available { .. } => {}
    }

    if !yes && std::io::stdin().is_terminal() {
        let exe = std::env::current_exe()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| "the running wf binary".to_string());
        eprint!(
            "Replace {exe} (current {}) with version {target}? [y/N] ",
            update::CURRENT_VERSION
        );
        let answer = tokio::task::spawn_blocking(|| {
            use std::io::BufRead;
            let stdin = std::io::stdin();
            let mut line = String::new();
            stdin.lock().read_line(&mut line).map(|_| line)
        })
        .await
        .map_err(|err| CliError::Internal(format!("failed to read confirmation: {err}")))?
        .map_err(CliError::Io)?;
        let normalized = answer.trim().to_ascii_lowercase();
        if normalized != "y" && normalized != "yes" {
            eprintln!("Update cancelled.");
            let data = json!({
                "applied": false,
                "decision": "cancelled",
                "target": target,
            });
            return render_envelope(cli.output, OutputEnvelope::success("update-apply", data));
        }
    }

    let transport = HttpReleaseTransport::new().map_err(map_update_error)?;
    let options = ApplyOptions {
        base_url,
        target_version: target,
        platform,
        allow_missing_checksum,
    };
    let outcome = update::apply(&StdUpdateFs, &transport, &options)
        .await
        .map_err(map_update_error)?;
    let data = json!({
        "applied": true,
        "version": outcome.version.to_string(),
        "previous_version": outcome.previous_version.to_string(),
        "exe": outcome.exe.to_string_lossy(),
        "backup_path": outcome.backup_path.to_string_lossy(),
        "checksum_verified": outcome.checksum_verified,
    });
    render_envelope(cli.output, OutputEnvelope::success("update-apply", data))
}

fn rollback(cli: &Cli) -> CliResult<()> {
    let outcome = update::rollback(&StdUpdateFs).map_err(map_update_error)?;
    let data = json!({
        "restored": true,
        "exe": outcome.exe.to_string_lossy(),
        "restored_from": outcome.restored_from.to_string_lossy(),
        "previous_version": outcome.previous_version,
    });
    render_envelope(cli.output, OutputEnvelope::success("update-rollback", data))
}

fn status(cli: &Cli) -> CliResult<()> {
    let report = update::status(&StdUpdateFs).map_err(map_update_error)?;
    let data = json!({
        "current_version": report.current_version.to_string(),
        "exe": report.exe.to_string_lossy(),
        "backup_path": report.backup_path.to_string_lossy(),
        "backup_exists": report.backup_exists,
        "last_update": report.last_update,
    });
    render_envelope(cli.output, OutputEnvelope::success("update-status", data))
}
#[cfg(test)]
mod tests {
    use clap::Parser;

    use crate::args::{Cli, UpdateSub};

    #[test]
    fn cli_parses_update_subcommands() {
        let cases: Vec<Vec<&str>> = vec![
            vec!["wf", "update", "check", "--version", "0.2.0"],
            vec!["wf", "update", "apply", "--allow-missing-checksum", "--yes"],
            vec!["wf", "update", "rollback"],
            vec!["wf", "update", "status"],
        ];
        for case in cases {
            let cli = Cli::try_parse_from(&case).expect("parse update command");
            assert!(matches!(cli.command, Some(crate::Command::Update { .. })));
        }
        let cli =
            Cli::try_parse_from(["wf", "update", "apply", "--allow-missing-checksum", "--yes"])
                .expect("parse apply");
        match cli.command {
            Some(crate::Command::Update {
                sub:
                    UpdateSub::Apply {
                        allow_missing_checksum,
                        yes,
                        ..
                    },
            }) => {
                assert!(allow_missing_checksum);
                assert!(yes);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }
}
