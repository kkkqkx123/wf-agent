//! Turning a validated config into a spawnable browser target.
//!
//! There is no connection manager here on purpose: every `ego-browser
//! nodejs` invocation is a short-lived process and all durable state lives
//! in the browser service. This module only resolves the executable and
//! proves the backend answers, so a broken install fails the startup probe
//! instead of the first model tool call.

use std::time::Duration;

use super::config::BrowserConfig;
use super::error::BrowserError;

/// Marker ending a complete `ego-browser skill` guide. A truncated guide is
/// a broken install, not a slow one.
const SKILL_GUIDE_END_MARKER: &str = "[ego-browser:skill] end of guide";
/// Breadcrumb printed by the readiness probe script.
const READY_PROBE_OUTPUT: &str = "wf-browser-ready";

/// Resolved spawn target for the browser backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserTarget {
    /// Absolute executable path, or the bare fallback name.
    pub exe: String,
    /// Value for `--ego-server-name`, when a named service is configured.
    pub server_name: Option<String>,
}

impl BrowserTarget {
    /// Arguments opening a script-reading `nodejs` invocation. The script
    /// itself travels over stdin, never over argv, so shell quoting cannot
    /// damage it.
    pub fn nodejs_args(&self) -> Vec<String> {
        let mut args = vec!["nodejs".to_string()];
        if let Some(name) = self.server_name.as_deref() {
            args.push(format!("--ego-server-name={name}"));
        }
        args
    }

    /// Arguments for a one-line `nodejs -e` probe. Only used for short
    /// ASCII-only probes; real scripts travel over stdin.
    pub fn nodejs_eval_args(&self, script: &str) -> Vec<String> {
        let mut args = self.nodejs_args();
        args.push("-e".to_string());
        args.push(script.to_string());
        args
    }
}

/// Build the spawn target from a validated config and a resolved binary.
/// `binary` is `None` for the container-less browser backend only when the
/// caller resolved nothing, which cannot happen: the browser always spawns
/// locally.
pub fn browser_target(
    config: &BrowserConfig,
    binary: Option<&str>,
) -> Result<BrowserTarget, BrowserError> {
    let exe = binary
        .map(str::to_string)
        .unwrap_or_else(|| config.binary.trim().to_string());
    if exe.is_empty() {
        return Err(BrowserError::Config(
            "browser binary must not be blank".to_string(),
        ));
    }
    Ok(BrowserTarget {
        exe,
        server_name: config
            .server_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string),
    })
}

/// Prove the backend answers: a complete skill guide plus one script round.
/// Both phases share the caller's startup budget; the phase, the target and
/// the budget are all named in the error so one log line is enough to act.
pub async fn probe_browser(target: &BrowserTarget, budget: Duration) -> Result<(), BrowserError> {
    let deadline = tokio::time::Instant::now() + budget;
    let skill = run_skill_guide(target, deadline).await?;
    if !skill.contains(SKILL_GUIDE_END_MARKER) {
        return Err(BrowserError::HandshakeFailed {
            detail: format!(
                "ego-browser skill guide is truncated (missing '{SKILL_GUIDE_END_MARKER}'); \
                 reinstall ego-lite or run 'ego-browser upgrade'"
            ),
        });
    }
    let probe = format!("console.log('{READY_PROBE_OUTPUT}')");
    let output = run_nodejs_eval(target, &probe, deadline).await?;
    if !output.contains(READY_PROBE_OUTPUT) {
        return Err(BrowserError::HandshakeFailed {
            detail: "ego-browser nodejs probe printed no output; the runtime is not answering"
                .to_string(),
        });
    }
    Ok(())
}

async fn run_skill_guide(
    target: &BrowserTarget,
    deadline: tokio::time::Instant,
) -> Result<String, BrowserError> {
    let mut command = tokio::process::Command::new(&target.exe);
    command.arg("skill").kill_on_drop(true);
    let output = timeout_at(deadline, command.output(), "skill guide").await?;
    if !output.status.success() {
        return Err(BrowserError::HandshakeFailed {
            detail: format!(
                "'ego-browser skill' exited with {}: {}",
                output.status,
                tail(&output.stderr)
            ),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

async fn run_nodejs_eval(
    target: &BrowserTarget,
    script: &str,
    deadline: tokio::time::Instant,
) -> Result<String, BrowserError> {
    let mut command = tokio::process::Command::new(&target.exe);
    command
        .args(target.nodejs_eval_args(script))
        .kill_on_drop(true);
    let output = timeout_at(deadline, command.output(), "nodejs probe").await?;
    if !output.status.success() {
        return Err(BrowserError::HandshakeFailed {
            detail: format!(
                "'ego-browser nodejs' exited with {}: {}",
                output.status,
                tail(&output.stderr)
            ),
        });
    }
    // Script output arrives on stderr with this binary; stdout stays empty.
    // Read the script channel first so a future stream swap stays compatible.
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if stderr.contains(READY_PROBE_OUTPUT) {
        return Ok(stderr);
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

async fn timeout_at<T>(
    deadline: tokio::time::Instant,
    future: impl std::future::Future<Output = std::io::Result<T>>,
    phase: &str,
) -> Result<T, BrowserError> {
    match tokio::time::timeout_at(deadline, future).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(BrowserError::BinaryMissing {
            binary: String::new(),
            detail: format!("browser probe ({phase}) could not spawn: {error}"),
        }),
        Err(_) => Err(BrowserError::HandshakeFailed {
            detail: format!("browser probe ({phase}) did not finish in time"),
        }),
    }
}

/// Last lines of a probe's stderr: enough to identify the failure without
/// flooding the log with a full guide dump.
fn tail(bytes: &[u8]) -> String {
    const LIMIT: usize = 500;
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim();
    if text.len() <= LIMIT {
        return text.to_string();
    }
    format!("...{}", &text[text.len() - LIMIT..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_carries_the_named_service() {
        let target = BrowserTarget {
            exe: "ego-browser".to_string(),
            server_name: Some("app-a".to_string()),
        };
        assert_eq!(
            target.nodejs_args(),
            vec!["nodejs".to_string(), "--ego-server-name=app-a".to_string()]
        );
        let plain = BrowserTarget {
            exe: "ego-browser".to_string(),
            server_name: None,
        };
        assert_eq!(plain.nodejs_args(), vec!["nodejs".to_string()]);
    }

    #[test]
    fn a_blank_binary_is_a_config_error() {
        let config = BrowserConfig {
            binary: "  ".to_string(),
            ..BrowserConfig::default()
        };
        assert!(browser_target(&config, None).is_err());
    }

    #[test]
    fn stderr_tail_stays_bounded() {
        assert_eq!(tail(b"oops"), "oops");
        let long = "x".repeat(600);
        let clipped = tail(long.as_bytes());
        assert!(clipped.len() < 600);
        assert!(clipped.starts_with("..."));
    }
}
