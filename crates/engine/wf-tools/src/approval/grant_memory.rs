//! Per-execution grant memory for the desktop and browser backends.
//!
//! Both backends let a human approval cover later calls of one execution
//! (a wider grant scope opted into per tool via metadata). The memory is
//! one structure with two separate process-wide tables: a desktop grant
//! and a browser grant cover different targets and must never hit each
//! other, so one backend's execution-wide consent cannot suppress the
//! other backend's prompt.

use wf_types::tool::Tool;

/// Metadata key carrying the computer grant scope (`per_call` default,
/// `per_target`, `per_execution`). Only computer tools set it.
pub const COMPUTER_GRANT_SCOPE_KEY: &str = "approval_scope";
/// Fixed target identity for the computer per-execution scope: the whole
/// desktop.
const COMPUTER_EXECUTION_TARGET: &str = "__execution__";
/// Metadata key carrying the browser grant scope (`per_execution` opts
/// into fewer prompts; `per_call` is the default and adds nothing). Only
/// browser tools set it.
pub const BROWSER_GRANT_SCOPE_KEY: &str = "browser_approval_scope";
/// Fixed target identity for the browser per-execution scope: the whole
/// browser service. Free-form scripts have no stable finer identity, so a
/// per-target level is not offered and would degrade to per-call anyway.
const BROWSER_EXECUTION_TARGET: &str = "__browser_service__";

/// Grant scope advertised by one computer tool, when it opts into fewer prompts.
pub fn computer_approval_scope(tool: Option<&Tool>) -> Option<String> {
    tool.and_then(|t| t.metadata.as_ref())
        .and_then(|m| m.custom_fields.as_ref())
        .and_then(|custom| custom.get(COMPUTER_GRANT_SCOPE_KEY))
        .and_then(|value| value.as_str())
        .map(str::to_string)
}

/// Target identity for one desktop call, for grant memory. Priority follows
/// the driver surface: explicit window identifiers, then process identifiers,
/// then the same names nested inside a target object. Unresolvable calls
/// return `None` so the caller degrades to asking every time.
pub fn computer_target_id(parameters: &serde_json::Value) -> Option<String> {
    let object = parameters.as_object()?;
    for key in ["window_id", "windowId", "wid"] {
        if let Some(value) = object.get(key) {
            let text = parameter_text(value);
            if !text.is_empty() {
                return Some(format!("window:{text}"));
            }
        }
    }
    for key in ["pid", "process_id", "processId"] {
        if let Some(value) = object.get(key) {
            let text = parameter_text(value);
            if !text.is_empty() {
                return Some(format!("pid:{text}"));
            }
        }
    }
    if let Some(target) = object.get("target").and_then(|value| value.as_object()) {
        for key in [
            "window_id",
            "windowId",
            "wid",
            "pid",
            "process_id",
            "processId",
        ] {
            if let Some(value) = target.get(key) {
                let text = parameter_text(value);
                if !text.is_empty() {
                    return Some(format!("target:{text}"));
                }
            }
        }
    }
    None
}

fn parameter_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.trim().to_string(),
        serde_json::Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// Per-execution grant memory. Keyed by execution plus target so grants
/// never cross executions; observation and input calls share the same
/// target namespace because the user perceives one window, not one tool.
/// Only explicit human approvals are recorded; automatic approvals and
/// terminal denials never write here.
#[derive(Debug, Default)]
pub struct GrantMemory {
    granted: std::sync::Mutex<std::collections::HashSet<String>>,
}

impl GrantMemory {
    pub fn new() -> Self {
        Self {
            granted: std::sync::Mutex::new(std::collections::HashSet::new()),
        }
    }

    fn key(execution_id: &str, target: &str) -> String {
        format!("{execution_id}\0{target}")
    }

    /// Whether this execution already holds a grant for this target.
    pub fn contains(&self, execution_id: &str, target: &str) -> bool {
        let granted = wf_common::lock::lock_ok(self.granted.lock());
        granted.contains(&Self::key(execution_id, target))
    }

    /// Record an explicit human approval.
    pub fn record(&self, execution_id: &str, target: &str) {
        let mut granted = wf_common::lock::lock_ok(self.granted.lock());
        granted.insert(Self::key(execution_id, target));
    }

    /// Drop one target after edited parameters fail recheck.
    pub fn invalidate(&self, execution_id: &str, target: &str) {
        let mut granted = wf_common::lock::lock_ok(self.granted.lock());
        granted.remove(&Self::key(execution_id, target));
    }

    /// Drop every grant for one execution. Called with session release.
    pub fn clear_execution(&self, execution_id: &str) {
        let prefix = format!("{execution_id}\0");
        let mut granted = wf_common::lock::lock_ok(self.granted.lock());
        granted.retain(|key| !key.starts_with(&prefix));
    }

    /// Best-effort count of granted targets for one execution.
    pub fn granted_count(&self, execution_id: &str) -> usize {
        let prefix = format!("{execution_id}\0");
        let granted = wf_common::lock::lock_ok(self.granted.lock());
        granted
            .iter()
            .filter(|key| key.starts_with(&prefix))
            .count()
    }
}

/// Whether a computer call may skip its prompt under a wider grant scope.
/// Terminal denials must be checked by the caller first; this helper only
/// reads memory. `per_execution` uses a fixed target, `per_target` uses the
/// extracted window or process identity, anything else asks every time.
pub fn computer_grant_hit(
    memory: &GrantMemory,
    execution_id: &str,
    tool: Option<&Tool>,
    parameters: &serde_json::Value,
) -> bool {
    match computer_approval_scope(tool).as_deref() {
        Some("per_execution") => memory.contains(execution_id, COMPUTER_EXECUTION_TARGET),
        Some("per_target") => computer_target_id(parameters)
            .map(|target| memory.contains(execution_id, &target))
            .unwrap_or(false),
        _ => false,
    }
}

/// Target identity to record after a human approval, or `None` when the
/// grant cannot be remembered and the next call must ask again.
pub fn computer_grant_target(
    tool: Option<&Tool>,
    parameters: &serde_json::Value,
) -> Option<String> {
    match computer_approval_scope(tool).as_deref() {
        Some("per_execution") => Some(COMPUTER_EXECUTION_TARGET.to_string()),
        Some("per_target") => computer_target_id(parameters),
        _ => None,
    }
}

static COMPUTER_GRANTS: std::sync::LazyLock<GrantMemory> =
    std::sync::LazyLock::new(GrantMemory::new);

/// Process-wide grant memory, keyed by execution plus target. The gate that
/// owns an execution shares this table; execution end clears its keys with
/// the session release so grants never cross executions.
pub fn computer_grants() -> &'static GrantMemory {
    &COMPUTER_GRANTS
}

/// Whether this execution already holds a grant that lets this call skip its
/// prompt. Terminal denials must be checked first by the caller.
pub fn computer_grant_hit_for(
    execution_id: &str,
    tool: Option<&Tool>,
    parameters: &serde_json::Value,
) -> bool {
    computer_grant_hit(computer_grants(), execution_id, tool, parameters)
}

/// Record an explicit human approval for later calls.
pub fn record_computer_grant_for(execution_id: &str, target: &str) {
    computer_grants().record(execution_id, target);
}

/// Drop one target after edited parameters fail recheck.
pub fn invalidate_computer_grant_for(execution_id: &str, target: &str) {
    computer_grants().invalidate(execution_id, target);
}

/// Drop every grant for one execution, with session release.
pub fn clear_computer_grants_for_execution(execution_id: &str) {
    computer_grants().clear_execution(execution_id);
}

/// Grant scope advertised by one browser tool, when it opts into fewer prompts.
pub fn browser_approval_scope(tool: Option<&Tool>) -> Option<String> {
    tool.and_then(|t| t.metadata.as_ref())
        .and_then(|m| m.custom_fields.as_ref())
        .and_then(|custom| custom.get(BROWSER_GRANT_SCOPE_KEY))
        .and_then(|value| value.as_str())
        .map(str::to_string)
}

static BROWSER_GRANTS: std::sync::LazyLock<GrantMemory> =
    std::sync::LazyLock::new(GrantMemory::new);

/// Process-wide browser grant memory, keyed by execution. The table is
/// shared in shape with the computer one but separate in content: a
/// desktop `per_execution` grant and a browser one cover different
/// targets and must not hit each other.
pub fn browser_grants() -> &'static GrantMemory {
    &BROWSER_GRANTS
}

/// Whether this execution already holds a browser grant that lets this
/// call skip its prompt. Only `per_execution` grants; terminal denials
/// must be checked by the caller first.
pub fn browser_grant_hit_for(execution_id: &str, tool: Option<&Tool>) -> bool {
    match browser_approval_scope(tool).as_deref() {
        Some("per_execution") => browser_grants().contains(execution_id, BROWSER_EXECUTION_TARGET),
        _ => false,
    }
}

/// Target identity to record after a human approval of a browser call, or
/// `None` when the call must keep asking.
pub fn browser_grant_target(tool: Option<&Tool>) -> Option<String> {
    match browser_approval_scope(tool).as_deref() {
        Some("per_execution") => Some(BROWSER_EXECUTION_TARGET.to_string()),
        _ => None,
    }
}

/// Record an explicit human approval for later browser calls.
pub fn record_browser_grant_for(execution_id: &str, target: &str) {
    browser_grants().record(execution_id, target);
}

/// Drop one browser target after edited parameters fail recheck.
pub fn invalidate_browser_grant_for(execution_id: &str, target: &str) {
    browser_grants().invalidate(execution_id, target);
}

/// Drop every browser grant for one execution, with space release.
pub fn clear_browser_grants_for_execution(execution_id: &str) {
    browser_grants().clear_execution(execution_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_tables_never_hit_each_other() {
        // The tables are separate statics, so a desktop grant for one
        // execution never satisfies a browser call and vice versa. The
        // fixed execution targets also differ, verified here on fresh
        // instances to stay independent of process-wide state.
        let computer = GrantMemory::new();
        computer.record("exec-a", "__execution__");
        assert!(computer.contains("exec-a", "__execution__"));
        assert!(!computer.contains("exec-a", "__browser_service__"));
        let browser = GrantMemory::new();
        browser.record("exec-a", "__browser_service__");
        assert!(browser.contains("exec-a", "__browser_service__"));
        assert!(!browser.contains("exec-a", "__execution__"));
    }
}
