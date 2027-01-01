use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use wf_types::events::{BaseEvent, EventType};

use super::actions::{optional_bool_param, param, ActionOutcome, ActionRequest};
use super::types::{GitError, GitResult};
use crate::infra::context::ApiContext;

const ASKPASS_SCRIPT: &str = r#"#!/bin/sh
dir="$WF_ASKPASS_DIR"
token="$$-$(date +%s%N 2>/dev/null || date +%s)-$RANDOM"
prompt="$1"
printf '%s\n' "$prompt" > "$dir/req-$token"
i=0
while [ "$i" -lt 2400 ]; do
  if [ -f "$dir/res-$token" ]; then
    cat "$dir/res-$token"
    rm -f "$dir/res-$token" "$dir/req-$token"
    exit 0
  fi
  if [ -f "$dir/cancel-$token" ]; then
    rm -f "$dir/req-$token" "$dir/cancel-$token"
    exit 1
  fi
  i=$((i+1))
  sleep 0.05
done
rm -f "$dir/req-$token"
exit 1
"#;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn pending() -> &'static Mutex<HashMap<String, PathBuf>> {
    static PENDING: OnceLock<Mutex<HashMap<String, PathBuf>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_pending() -> std::sync::MutexGuard<'static, HashMap<String, PathBuf>> {
    match pending().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// One askpass rendezvous directory bound to a single git command. The helper
/// script asks the server process for credentials through files; the server
/// publishes a bus event and writes the answer received over the action entry.
pub struct Session {
    dir: PathBuf,
    script: PathBuf,
}

impl Session {
    pub fn new() -> GitResult<Self> {
        let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wf-askpass-{}-{}", std::process::id(), nonce));
        std::fs::create_dir_all(&dir)
            .map_err(|e| GitError::Command(format!("askpass directory failed: {e}")))?;
        let script = dir.join("askpass.sh");
        std::fs::write(&script, ASKPASS_SCRIPT)
            .map_err(|e| GitError::Command(format!("askpass helper failed: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755));
        }
        Ok(Self { dir, script })
    }

    pub fn configure(&self, cmd: &mut Command) {
        cmd.env("WF_ASKPASS_DIR", &self.dir)
            .env("GIT_ASKPASS", &self.script)
            .env("SSH_ASKPASS", &self.script)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env("DISPLAY", ":0");
    }

    pub fn poll(&self, ctx: &ApiContext, root: &Path, seen: &mut HashSet<String>) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(token) = name.strip_prefix("req-") else {
                continue;
            };
            if seen.contains(token) {
                continue;
            }
            let Ok(prompt) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let prompt = prompt.trim().to_string();
            if prompt.is_empty() {
                continue;
            }
            seen.insert(token.to_string());
            lock_pending().insert(token.to_string(), self.dir.clone());
            publish_askpass(ctx, root, token, &prompt);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn classify_prompt(prompt: &str) -> &'static str {
    let lower = prompt.to_ascii_lowercase();
    if lower.contains("passphrase") {
        "passphrase"
    } else if lower.contains("password") {
        "password"
    } else if lower.contains("username") || lower.contains("user name") || lower.contains("login") {
        "username"
    } else if lower.contains("fingerprint")
        || lower.contains("yes/no")
        || lower.contains("continue connecting")
        || lower.contains("are you sure")
        || lower.contains("(yes")
    {
        "confirm"
    } else {
        "text"
    }
}

fn publish_askpass(ctx: &ApiContext, root: &Path, request_id: &str, prompt: &str) {
    let mut metadata = HashMap::new();
    metadata.insert("source".to_string(), serde_json::json!("askpass"));
    metadata.insert("request_id".to_string(), serde_json::json!(request_id));
    metadata.insert("prompt".to_string(), serde_json::json!(prompt));
    metadata.insert(
        "kind".to_string(),
        serde_json::json!(classify_prompt(prompt)),
    );
    metadata.insert(
        "directory".to_string(),
        serde_json::json!(root.to_string_lossy().to_string()),
    );
    let event = BaseEvent {
        id: wf_common::generate_id(),
        r#type: EventType::GitAskpass,
        timestamp: wf_common::now(),
        workflow_id: None,
        execution_id: None,
        agent_loop_id: None,
        event_name: Some("git.askpass".to_string()),
        metadata: Some(metadata),
    };
    let _ = ctx.event_bus.publish(event);
}

/// Action entry for answering one pending askpass prompt. It is handled
/// before the repository write lock so it can answer a command that is
/// currently running and holding that lock.
pub fn respond_action(action: &str, request: &ActionRequest) -> GitResult<ActionOutcome> {
    let request_id = param(request, "request_id")?;
    if request_id.len() > 128
        || request_id
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
    {
        return Err(GitError::Precondition(
            "invalid askpass request id".to_string(),
        ));
    }
    let cancel = optional_bool_param(request, "cancel")?;
    let answer = request.params.get("answer").cloned().unwrap_or_default();
    if answer.len() > 4096 || answer.contains(['\r', '\n', '\0']) {
        return Err(GitError::Precondition("invalid askpass answer".to_string()));
    }
    let dir = lock_pending().remove(&request_id).ok_or_else(|| {
        GitError::Precondition("askpass request is not pending or already answered".to_string())
    })?;
    if cancel {
        let marker = dir.join(format!("cancel-{request_id}"));
        std::fs::write(&marker, b"")
            .map_err(|e| GitError::Command(format!("askpass cancel failed: {e}")))?;
    } else {
        let reply = dir.join(format!("res-{request_id}"));
        let payload = format!("{answer}\n");
        std::fs::write(&reply, payload.as_bytes())
            .map_err(|e| GitError::Command(format!("askpass answer failed: {e}")))?;
    }
    Ok(ActionOutcome {
        action: action.to_string(),
        ok: true,
        message: if cancel {
            "askpass cancelled".to_string()
        } else {
            "askpass answered".to_string()
        },
        echo: "git askpass respond".to_string(),
        directory: None,
        output: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_classification_covers_credentials_and_host_keys() {
        assert_eq!(
            classify_prompt("Username for 'https://example.com':"),
            "username"
        );
        assert_eq!(classify_prompt("Password for 'https://a@b':"), "password");
        assert_eq!(
            classify_prompt("Enter passphrase for key '/tmp/id':"),
            "passphrase"
        );
        assert_eq!(
            classify_prompt(
                "The authenticity of host 'x' can't be established. Continue connecting (yes/no)?"
            ),
            "confirm"
        );
        assert_eq!(classify_prompt("Token:"), "text");
    }
}
