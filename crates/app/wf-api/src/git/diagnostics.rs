use std::path::{Component, Path, PathBuf};

use super::config::{command_timeout_ms, find_repo_root, git_config, repo_root_for};
use super::runner::{run_git, run_git_with_input};
use super::types::{
    CredentialClearResult, CredentialHelperInfo, GitDiagnostics, GitError, GitResult,
    RepositoryRisk, RiskItem,
};
use crate::infra::context::ApiContext;

const MIN_GIT_VERSION: &str = "2.24";
const MIN_GIT_VERSION_PARTS: (u32, u32) = (2, 24);

fn normalized_path(root: &Path, joined: &Path) -> PathBuf {
    let mut out = PathBuf::from(root);
    if let Ok(rel) = joined.strip_prefix(root) {
        for component in rel.components() {
            match component {
                Component::ParentDir => {
                    out.pop();
                }
                Component::CurDir => {}
                other => out.push(other.as_os_str()),
            }
        }
    }
    out
}

fn resolve_git_path(root: &Path, raw: &str) -> Option<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        Some(path.to_path_buf())
    } else {
        Some(normalized_path(root, &root.join(path)))
    }
}

fn probe_dir(ctx: &ApiContext, dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = dir {
        if dir.is_absolute() && dir.is_dir() {
            return dir.to_path_buf();
        }
    }
    if let Some(root) = ctx
        .user_git_config()
        .and_then(|config| config.repo_root.as_deref())
        .map(PathBuf::from)
    {
        if root.is_absolute() && root.is_dir() {
            return root;
        }
    }
    std::env::temp_dir()
}

fn parse_version(output: &str) -> Option<(u32, u32, String)> {
    let line = output.lines().next()?.trim();
    let rest = line.strip_prefix("git version ")?;
    let token = rest.split_whitespace().next()?;
    let numeric: Vec<&str> = token.split('.').take(3).collect();
    let major = numeric.first()?.trim_start_matches('v').parse().ok()?;
    let minor = numeric.get(1)?;
    let minor: u32 = minor
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()?;
    Some((major, minor, rest.to_string()))
}

fn is_executable_config(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "core.fsmonitor"
            | "core.sshcommand"
            | "core.hookspath"
            | "core.pager"
            | "core.editor"
            | "core.gitproxy"
            | "sequence.editor"
            | "diff.external"
            | "credential.helper"
            | "gpg.program"
            | "gpg.ssh.program"
    ) {
        return true;
    }
    if lower.starts_with("filter.")
        && (lower.ends_with(".clean") || lower.ends_with(".smudge") || lower.ends_with(".process"))
    {
        return true;
    }
    if lower.starts_with("diff.") && (lower.ends_with(".textconv") || lower.ends_with(".external"))
    {
        return true;
    }
    if lower.starts_with("merge.") && lower.ends_with(".driver") {
        return true;
    }
    if lower.starts_with("credential.") && lower.ends_with(".helper") {
        return true;
    }
    if lower.starts_with("remote.")
        && (lower.ends_with(".uploadpack")
            || lower.ends_with(".receivepack")
            || lower.ends_with(".proxy"))
    {
        return true;
    }
    if lower.starts_with("submodule.") && lower.ends_with(".update") {
        return true;
    }
    if lower.starts_with("pager.") {
        return true;
    }
    false
}

fn config_risk_kind(key: &str) -> &'static str {
    let lower = key.to_ascii_lowercase();
    if lower == "core.fsmonitor" {
        "fsmonitor"
    } else if lower == "core.hookspath" {
        "hooks_path"
    } else if lower == "credential.helper" || lower.starts_with("credential.") {
        "credential_helper"
    } else if lower.starts_with("filter.") {
        "filter"
    } else if lower.starts_with("diff.") {
        "diff"
    } else if lower.starts_with("merge.") {
        "merge_driver"
    } else if lower.starts_with("remote.") {
        "remote_command"
    } else if lower.starts_with("submodule.") {
        "submodule"
    } else if lower.starts_with("pager.") || lower == "core.pager" {
        "pager"
    } else if lower == "core.editor" || lower == "sequence.editor" {
        "editor"
    } else {
        "command"
    }
}

fn parse_local_config(output: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    for record in output.split('\0') {
        if record.is_empty() {
            continue;
        }
        let (key, value) = match record.split_once('\n') {
            Some((key, value)) => (key, value),
            None => (record, ""),
        };
        entries.push((key.trim().to_string(), value.to_string()));
    }
    entries
}

fn is_disabled_value(key: &str, value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() {
        return true;
    }
    if key.eq_ignore_ascii_case("core.fsmonitor") {
        return matches!(
            value.to_ascii_lowercase().as_str(),
            "false" | "off" | "no" | "0"
        );
    }
    false
}

fn fnv1a64(items: &[RiskItem]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for item in items {
        for part in [&item.kind, &item.key, &item.value] {
            for byte in part.as_bytes() {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x100000001b3);
            }
            hash ^= 0xff;
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    format!("{hash:016x}")
}

fn hook_entries(hooks_dir: &Path) -> Vec<RiskItem> {
    let mut items = Vec::new();
    let Ok(read_dir) = std::fs::read_dir(hooks_dir) else {
        return items;
    };
    let mut paths: Vec<PathBuf> = read_dir
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_file())
        .collect();
    paths.sort();
    for path in paths {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.is_empty() || name.ends_with(".sample") || name.starts_with('.') {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap_or_default();
        let content_hash = fnv1a64(&[RiskItem {
            kind: "hook_content".to_string(),
            key: name.clone(),
            value: String::from_utf8_lossy(&bytes[..bytes.len().min(256 * 1024)]).into_owned(),
        }]);
        items.push(RiskItem {
            kind: "hook".to_string(),
            key: name,
            value: content_hash,
        });
    }
    items
}

pub(crate) fn repository_risk(ctx: &ApiContext, root: &Path, timeout: u64) -> RepositoryRisk {
    let git_common_dir = run_git(ctx, root, &["rev-parse", "--git-common-dir"], timeout)
        .ok()
        .map(|out| {
            let raw = out.stdout.trim();
            let path = Path::new(raw);
            if raw.is_empty() {
                root.join(".git")
            } else if path.is_absolute() {
                path.to_path_buf()
            } else {
                normalized_path(root, &root.join(path))
            }
        })
        .unwrap_or_else(|| root.join(".git"))
        .to_string_lossy()
        .to_string();
    let mut items: Vec<RiskItem> = Vec::new();
    let mut hooks_dir =
        resolve_git_path(root, ".git/hooks").unwrap_or_else(|| root.join(".git/hooks"));
    let mut hooks_path_configured = false;
    if let Ok(out) = run_git(ctx, root, &["config", "--local", "--list", "-z"], timeout) {
        for (key, value) in parse_local_config(&out.stdout) {
            if key.eq_ignore_ascii_case("core.hookspath") && !value.trim().is_empty() {
                hooks_path_configured = true;
                let trimmed = value.trim();
                hooks_dir = resolve_git_path(root, trimmed)
                    .unwrap_or_else(|| normalized_path(root, &root.join(trimmed)));
            }
            if is_executable_config(&key) && !is_disabled_value(&key, &value) {
                items.push(RiskItem {
                    kind: config_risk_kind(&key).to_string(),
                    key,
                    value: value.chars().take(512).collect(),
                });
            }
        }
    }
    if !hooks_path_configured {
        if let Ok(out) = run_git(ctx, root, &["rev-parse", "--git-path", "hooks"], timeout) {
            if let Some(dir) = resolve_git_path(root, out.stdout.trim()) {
                hooks_dir = dir;
            }
        }
    }
    items.extend(hook_entries(&hooks_dir));
    items.sort_by(|a, b| (&a.kind, &a.key, &a.value).cmp(&(&b.kind, &b.key, &b.value)));
    items.dedup();
    let fingerprint = fnv1a64(&items);
    RepositoryRisk {
        root: root.to_string_lossy().to_string(),
        git_common_dir,
        fingerprint,
        items,
    }
}

fn credential_helpers(ctx: &ApiContext, cwd: &Path, timeout: u64) -> Vec<CredentialHelperInfo> {
    let out = match run_git(
        ctx,
        cwd,
        &["config", "--show-origin", "--get-all", "credential.helper"],
        timeout,
    ) {
        Ok(out) => out,
        Err(_) => return Vec::new(),
    };
    let mut helpers = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for line in out.stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (origin, helper) = match line.split_once('\t') {
            Some((origin, helper)) => (origin.trim(), helper.trim()),
            None => ("", line),
        };
        if helper.is_empty() {
            continue;
        }
        let info = CredentialHelperInfo {
            origin: origin.chars().take(256).collect(),
            helper: helper.chars().take(512).collect(),
        };
        let key = format!("{}\u{0}{}", info.origin, info.helper);
        if seen.insert(key) {
            helpers.push(info);
            if helpers.len() >= 32 {
                break;
            }
        }
    }
    helpers
}

pub fn diagnostics(ctx: &ApiContext, dir: Option<&Path>) -> GitResult<GitDiagnostics> {
    let _ = git_config(ctx)?;
    let timeout = command_timeout_ms(ctx, false);
    let cwd = probe_dir(ctx, dir);
    let program = super::config::git_program(ctx);
    let (version, program_error, meets_minimum) = match run_git(ctx, &cwd, &["--version"], timeout)
    {
        Ok(out) => match parse_version(&out.stdout) {
            Some((major, minor, raw)) => {
                let meets = (major, minor) >= MIN_GIT_VERSION_PARTS;
                (Some(raw), None, meets)
            }
            None => (
                None,
                Some("could not parse git version output".to_string()),
                false,
            ),
        },
        Err(err) => (None, Some(err.to_string()), false),
    };
    let (credential_helpers, repository, trust) = if program_error.is_some() {
        (Vec::new(), None, None)
    } else {
        let helpers = credential_helpers(ctx, &cwd, timeout);
        let root = repo_root_for(ctx, dir)
            .ok()
            .or_else(|| find_repo_root(&cwd, None));
        let repository = root
            .as_ref()
            .map(|root| repository_risk(ctx, root, timeout));
        let trust = root
            .as_ref()
            .map(|root| super::trust::status(ctx, root, timeout));
        (helpers, repository, trust)
    };
    Ok(GitDiagnostics {
        program,
        version,
        min_version: MIN_GIT_VERSION.to_string(),
        meets_minimum,
        program_error,
        credential_helpers,
        repository,
        trust,
    })
}

fn validate_credential_host(raw: &str) -> GitResult<String> {
    let host = raw.trim();
    if host.is_empty()
        || host.len() > 255
        || host.chars().any(|c| {
            c.is_control() || c.is_whitespace() || matches!(c, '=' | '/' | '\\' | '&' | '\n' | '\r')
        })
    {
        return Err(GitError::Precondition(
            "invalid credential host".to_string(),
        ));
    }
    Ok(host.to_string())
}

fn validate_credential_username(raw: Option<&str>) -> GitResult<Option<String>> {
    let Some(username) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if username.len() > 256
        || username
            .chars()
            .any(|c| c.is_control() || matches!(c, '\n' | '\r'))
    {
        return Err(GitError::Precondition(
            "invalid credential username".to_string(),
        ));
    }
    Ok(Some(username.to_string()))
}

/// Ask configured credential helpers to erase the stored credential for one
/// host through `git credential reject`; no server-side credential store is
/// assumed.
pub fn clear_saved_credential(
    ctx: &ApiContext,
    dir: Option<&Path>,
    host: &str,
    username: Option<&str>,
) -> GitResult<CredentialClearResult> {
    let _ = git_config(ctx)?;
    let host = validate_credential_host(host)?;
    let username = validate_credential_username(username)?;
    let cwd = probe_dir(ctx, dir);
    let timeout = command_timeout_ms(ctx, false);
    let mut input = format!("protocol=https\nhost={host}\n");
    if let Some(username) = username {
        input.push_str(&format!("username={username}\n"));
    }
    input.push('\n');
    run_git_with_input(
        ctx,
        &cwd,
        &["credential", "reject"],
        timeout,
        input.as_bytes(),
    )?;
    Ok(CredentialClearResult {
        host,
        rejected: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parser_accepts_git_banners() {
        assert_eq!(
            parse_version("git version 2.43.0\n").map(|(maj, min, _)| (maj, min)),
            Some((2, 43))
        );
        assert_eq!(
            parse_version("git version 2.30.0.windows.1").map(|(maj, min, _)| (maj, min)),
            Some((2, 30))
        );
        assert!(parse_version("nonsense").is_none());
    }

    #[test]
    fn risk_kinds_cover_executable_configs() {
        assert!(is_executable_config("core.fsmonitor"));
        assert!(is_executable_config("filter.lfs.clean"));
        assert!(is_executable_config("diff.custom.textconv"));
        assert!(is_executable_config(
            "credential.https://example.com.helper"
        ));
        assert!(!is_executable_config("user.email"));
        assert!(!is_executable_config("core.autocrlf"));
    }

    #[test]
    fn fingerprint_changes_with_content() {
        let a = vec![RiskItem {
            kind: "hook".to_string(),
            key: "pre-commit".to_string(),
            value: "a".to_string(),
        }];
        let b = vec![RiskItem {
            kind: "hook".to_string(),
            key: "pre-commit".to_string(),
            value: "b".to_string(),
        }];
        assert_ne!(fnv1a64(&a), fnv1a64(&b));
        assert_eq!(fnv1a64(&a), fnv1a64(&a));
    }

    #[test]
    fn local_config_parser_handles_nul_records() {
        let parsed = parse_local_config("core.bare\nfalse\0filter.x.clean\ncat\0");
        assert_eq!(
            parsed,
            vec![
                ("core.bare".to_string(), "false".to_string()),
                ("filter.x.clean".to_string(), "cat".to_string())
            ]
        );
    }

    #[test]
    fn credential_host_validation_rejects_control_characters() {
        assert!(validate_credential_host("git.example.com").is_ok());
        assert!(validate_credential_host("bad host").is_err());
        assert!(validate_credential_host("host\nprotocol=ssh").is_err());
        assert!(validate_credential_host("").is_err());
    }
}
