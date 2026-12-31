use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use super::actions::{optional_param, ActionOutcome, ActionRequest};
use super::config::command_timeout_ms;
use super::diagnostics::repository_risk;
use super::types::{GitError, GitResult, GitTrustView};
use crate::infra::context::ApiContext;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct TrustFile {
    #[serde(default)]
    approved: BTreeMap<String, String>,
    #[serde(default)]
    ignored: BTreeSet<String>,
}

struct TrustStore {
    path: Option<PathBuf>,
    state: Mutex<TrustFile>,
}

impl TrustStore {
    fn load() -> Self {
        let path = trust_file_path();
        let file = path
            .as_deref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice::<TrustFile>(&bytes).ok())
            .unwrap_or_default();
        Self {
            path,
            state: Mutex::new(file),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TrustFile> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn persist(&self, file: &TrustFile) {
        let Some(path) = self.path.as_deref() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(bytes) = serde_json::to_vec_pretty(file) else {
            return;
        };
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

fn trust_file_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("WF_GIT_TRUST_FILE") {
        if !path.is_empty() {
            return Some(PathBuf::from(path));
        }
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".wf").join("git-trust.json"))
}

fn store() -> &'static TrustStore {
    static STORE: OnceLock<TrustStore> = OnceLock::new();
    STORE.get_or_init(TrustStore::load)
}

/// Compute the trust view for one repository. Repositories without executable
/// configuration or hooks are trusted automatically; otherwise the stored
/// approval must match the current risk fingerprint.
pub fn status(ctx: &ApiContext, root: &Path, timeout: u64) -> GitTrustView {
    let risk = repository_risk(ctx, root, timeout);
    if risk.items.is_empty() {
        return GitTrustView {
            state: "trusted".to_string(),
            fingerprint: risk.fingerprint,
            approved_fingerprint: None,
            ignored: false,
            items: risk.items,
        };
    }
    let file = store().lock();
    let approved_fingerprint = file.approved.get(&risk.git_common_dir).cloned();
    let ignored = file.ignored.contains(&risk.git_common_dir);
    let state = if ignored {
        "ignored"
    } else {
        match approved_fingerprint.as_deref() {
            Some(fingerprint) if fingerprint == risk.fingerprint => "trusted",
            Some(_) => "fingerprint_changed",
            None => "approval_required",
        }
    };
    GitTrustView {
        state: state.to_string(),
        fingerprint: risk.fingerprint,
        approved_fingerprint,
        ignored,
        items: risk.items,
    }
}

/// Reject write actions while the repository is not trusted.
pub fn ensure_write_allowed(ctx: &ApiContext, root: &Path) -> GitResult<()> {
    let timeout = command_timeout_ms(ctx, false);
    let view = status(ctx, root, timeout);
    if view.state == "trusted" {
        return Ok(());
    }
    Err(GitError::Untrusted(format!(
        "repository at {} requires trust approval (state: {}, fingerprint: {})",
        root.display(),
        view.state,
        view.fingerprint
    )))
}

pub fn handle(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &Path,
) -> Option<GitResult<ActionOutcome>> {
    match action {
        "trust.approve" => Some(approve(ctx, action, request, root)),
        "trust.ignore" => Some(ignore(ctx, action, root)),
        "trust.revoke" => Some(revoke(ctx, action, root)),
        _ => None,
    }
}

fn approve(
    ctx: &ApiContext,
    action: &str,
    request: &ActionRequest,
    root: &Path,
) -> GitResult<ActionOutcome> {
    let timeout = command_timeout_ms(ctx, false);
    let risk = repository_risk(ctx, root, timeout);
    if let Some(expected) = optional_param(request, "fingerprint") {
        if expected != risk.fingerprint {
            return Err(GitError::Precondition(
                "repository fingerprint changed; review the risk list and approve again"
                    .to_string(),
            ));
        }
    }
    let mut file = store().lock();
    file.ignored.remove(&risk.git_common_dir);
    file.approved
        .insert(risk.git_common_dir.clone(), risk.fingerprint.clone());
    store().persist(&file);
    Ok(ActionOutcome {
        action: action.to_string(),
        ok: true,
        message: format!("trusted repository at {}", root.display()),
        echo: "git trust approve".to_string(),
        directory: None,
        output: None,
    })
}

fn ignore(ctx: &ApiContext, action: &str, root: &Path) -> GitResult<ActionOutcome> {
    let timeout = command_timeout_ms(ctx, false);
    let risk = repository_risk(ctx, root, timeout);
    let mut file = store().lock();
    file.approved.remove(&risk.git_common_dir);
    file.ignored.insert(risk.git_common_dir.clone());
    store().persist(&file);
    Ok(ActionOutcome {
        action: action.to_string(),
        ok: true,
        message: format!("ignored trust prompt for {}", root.display()),
        echo: "git trust ignore".to_string(),
        directory: None,
        output: None,
    })
}

fn revoke(ctx: &ApiContext, action: &str, root: &Path) -> GitResult<ActionOutcome> {
    let timeout = command_timeout_ms(ctx, false);
    let risk = repository_risk(ctx, root, timeout);
    let mut file = store().lock();
    file.approved.remove(&risk.git_common_dir);
    file.ignored.remove(&risk.git_common_dir);
    store().persist(&file);
    Ok(ActionOutcome {
        action: action.to_string(),
        ok: true,
        message: format!("revoked trust for {}", root.display()),
        echo: "git trust revoke".to_string(),
        directory: None,
        output: None,
    })
}
