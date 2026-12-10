//! Tool approval coordination: policy evaluation, batching and results.
//!
//! The coordinator decides per tool call whether it can run automatically
//! ([`ApprovalDecision::Approve`]), must be denied, or has to be escalated to
//! a human ([`ApprovalDecision::Ask`]). The concrete policies live in the
//! [`file_policy`], [`network_policy`] and [`mcp`] submodules.

pub mod file_policy;
pub mod mcp;
pub mod network_policy;
pub mod path_grants;

#[cfg(test)]
mod tests;

pub use file_policy::check_file_permission;
pub use mcp::{check_mcp_approval, McpToolContext};

use std::collections::HashMap;

/// Metadata key a predefined tool sets to opt into the manual gate. A tool
/// carrying this marker is escalated to a human on every call, regardless of
/// the automatic policy outcome; policy denials still win and stay terminal.
pub const MANUAL_GATE_METADATA_KEY: &str = "requires_manual_gate";
/// Metadata key carrying the computer grant scope (`per_call` default,
/// `per_target`, `per_execution`). Only computer tools set it.
pub const COMPUTER_GRANT_SCOPE_KEY: &str = "approval_scope";
/// Fixed target identity for the per-execution scope: the whole desktop.
const COMPUTER_EXECUTION_TARGET: &str = "__execution__";

/// Whether a registered tool is marked as requiring manual gating.
pub fn requires_manual_gate(tool: Option<&Tool>) -> bool {
    tool.and_then(|t| t.metadata.as_ref())
        .and_then(|m| m.custom_fields.as_ref())
        .and_then(|custom| custom.get(MANUAL_GATE_METADATA_KEY))
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

/// Grant scope advertised by one computer tool, when it opts into fewer prompts.
pub fn computer_approval_scope(tool: Option<&Tool>) -> Option<String> {
    tool
        .and_then(|t| t.metadata.as_ref())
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
        for key in ["window_id", "windowId", "wid", "pid", "process_id", "processId"] {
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

/// Per-execution grant memory for desktop calls. Keyed by execution plus
/// target so grants never cross executions; observation and input calls share
/// the same target namespace because the user perceives one window, not one
/// tool. Only explicit human approvals are recorded; automatic approvals and
/// terminal denials never write here.
#[derive(Debug, Default)]
pub struct ComputerGrantMemory {
    granted: std::sync::Mutex<std::collections::HashSet<String>>,
}

impl ComputerGrantMemory {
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
        granted.iter().filter(|key| key.starts_with(&prefix)).count()
    }
}

/// Whether a computer call may skip its prompt under a wider grant scope.
/// Terminal denials must be checked by the caller first; this helper only
/// reads memory. `per_execution` uses a fixed target, `per_target` uses the
/// extracted window or process identity, anything else asks every time.
pub fn computer_grant_hit(
    memory: &ComputerGrantMemory,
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
pub fn computer_grant_target(tool: Option<&Tool>, parameters: &serde_json::Value) -> Option<String> {
    match computer_approval_scope(tool).as_deref() {
        Some("per_execution") => Some(COMPUTER_EXECUTION_TARGET.to_string()),
        Some("per_target") => computer_target_id(parameters),
        _ => None,
    }
}

static COMPUTER_GRANTS: std::sync::LazyLock<ComputerGrantMemory> =
    std::sync::LazyLock::new(ComputerGrantMemory::new);

/// Process-wide grant memory, keyed by execution plus target. The gate that
/// owns an execution shares this table; execution end clears its keys with
/// the session release so grants never cross executions.
pub fn computer_grants() -> &'static ComputerGrantMemory {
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

/// Metadata key carrying the browser grant scope (`per_execution` opts
/// into fewer prompts; `per_call` is the default and adds nothing). Only
/// browser tools set it, in a separate namespace from the computer scope:
/// one backend's execution-wide grant must never suppress the other
/// backend's prompt.
pub const BROWSER_GRANT_SCOPE_KEY: &str = "browser_approval_scope";
/// Fixed target identity for the browser per-execution scope: the whole
/// browser service. Free-form scripts have no stable finer identity, so a
/// per-target level is not offered and would degrade to per-call anyway.
const BROWSER_EXECUTION_TARGET: &str = "__browser_service__";

/// Grant scope advertised by one browser tool, when it opts into fewer prompts.
pub fn browser_approval_scope(tool: Option<&Tool>) -> Option<String> {
    tool.and_then(|t| t.metadata.as_ref())
        .and_then(|m| m.custom_fields.as_ref())
        .and_then(|custom| custom.get(BROWSER_GRANT_SCOPE_KEY))
        .and_then(|value| value.as_str())
        .map(str::to_string)
}

static BROWSER_GRANTS: std::sync::LazyLock<ComputerGrantMemory> =
    std::sync::LazyLock::new(ComputerGrantMemory::new);

/// Process-wide browser grant memory, keyed by execution. The table is
/// shared in shape with the computer one but separate in content: a
/// desktop `per_execution` grant and a browser one cover different
/// targets and must not hit each other.
pub fn browser_grants() -> &'static ComputerGrantMemory {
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

use wf_types::interaction::tool_approval::{ToolApprovalRequestData, ToolApprovalResponseData};
use wf_types::tool::approval::{
    CommandApprovalSettings, SecurityPreset, ToolApprovalOptions, ToolApprovalResult,
};
use wf_types::tool::file_permission::FileOperationType;
use wf_types::tool::{Tool, ToolRiskLevel};

use wf_shell::command_safety::{CommandDecision, CommandPolicy};
use wf_shell::config::ShellToolConfig;

use file_policy::{extract_file_operation, extract_file_paths, extract_shell_file_paths};
use mcp::handle_mcp_approval;
use network_policy::{domain_matches, extract_domain};
use path_grants::granted;

#[derive(Debug, Clone)]
pub struct ToolBatch {
    pub batch_id: String,
    pub tools: Vec<ToolApprovalRequestData>,
    pub auto_approved: Vec<usize>,
    pub pending: Vec<usize>,
    pub results: HashMap<String, ToolApprovalResponseData>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ApprovalDecision {
    Approve,
    Deny(String),
    Ask,
}

pub struct ToolApprovalCoordinator {
    options: ToolApprovalOptions,
    protect_controller: Option<crate::protect::ProtectController>,
}

impl ToolApprovalCoordinator {
    pub fn new(options: ToolApprovalOptions) -> Self {
        Self {
            options,
            protect_controller: None,
        }
    }

    pub fn with_defaults() -> Self {
        Self {
            options: ToolApprovalOptions::balanced_defaults(),
            protect_controller: None,
        }
    }

    pub fn with_protect_controller(mut self, pc: crate::protect::ProtectController) -> Self {
        self.protect_controller = Some(pc);
        self
    }

    pub fn process_batch(&self, tools: Vec<ToolApprovalRequestData>) -> ToolBatch {
        let decisions = self.evaluate(&tools);
        Self::build_batch(tools, &decisions)
    }

    /// Evaluate with per-request registry context (see
    /// [`McpToolContext`]). The context slice must align with `tools`;
    /// a shorter slice degrades the tail to parameter-only evaluation.
    pub fn evaluate_with_mcp_context(
        &self,
        tools: &[ToolApprovalRequestData],
        contexts: &[McpToolContext<'_>],
    ) -> Vec<ApprovalDecision> {
        tools
            .iter()
            .enumerate()
            .map(|(idx, t)| {
                let ctx = contexts.get(idx);
                self.check_approval(
                    t,
                    ctx.and_then(|c| c.tool),
                    ctx.and_then(|c| c.mcp_registry),
                )
            })
            .collect()
    }

    pub fn process_batch_with_mcp_context(
        &self,
        tools: Vec<ToolApprovalRequestData>,
        contexts: &[McpToolContext<'_>],
    ) -> ToolBatch {
        let decisions = self.evaluate_with_mcp_context(&tools, contexts);
        Self::batch_from_decisions(tools, &decisions)
    }

    /// Build a batch from precomputed decisions, avoiding a second
    /// evaluation pass when the caller already has them.
    pub fn batch_from_decisions(
        tools: Vec<ToolApprovalRequestData>,
        decisions: &[ApprovalDecision],
    ) -> ToolBatch {
        Self::build_batch(tools, decisions)
    }

    fn build_batch(
        tools: Vec<ToolApprovalRequestData>,
        decisions: &[ApprovalDecision],
    ) -> ToolBatch {
        let batch_id = wf_common::generate_id();
        let mut auto_approved = Vec::new();
        let mut pending = Vec::new();

        for (idx, decision) in decisions.iter().enumerate() {
            match decision {
                ApprovalDecision::Approve => {
                    auto_approved.push(idx);
                }
                _ => {
                    pending.push(idx);
                }
            }
        }

        ToolBatch {
            batch_id,
            tools,
            auto_approved,
            pending,
            results: HashMap::new(),
        }
    }

    /// Per-tool policy decisions, in input order. Unlike
    /// [`Self::process_batch`] this keeps explicit policy denials distinct
    /// from human-approval requests, so callers can finalize denied calls
    /// without escalating them to an interaction.
    pub fn evaluate(&self, tools: &[ToolApprovalRequestData]) -> Vec<ApprovalDecision> {
        tools
            .iter()
            .map(|t| self.check_approval(t, None, None))
            .collect()
    }

    fn check_approval(
        &self,
        tool: &ToolApprovalRequestData,
        mcp_tool: Option<&Tool>,
        mcp_registry: Option<&crate::mcp::connection::McpServerRegistry>,
    ) -> ApprovalDecision {
        let decision = self.check_approval_inner(tool, mcp_tool, mcp_registry);
        // A manual-gate tool is always escalated to a human. Policy denials
        // stay terminal so a gate can never widen the execution scope; every
        // other outcome (including an automatic approval) is raised to Ask.
        // The same wrapper covers rechecks, so edited arguments on a gated
        // tool are rejected instead of silently re-approved.
        if requires_manual_gate(mcp_tool) && !matches!(decision, ApprovalDecision::Deny(_)) {
            ApprovalDecision::Ask
        } else {
            decision
        }
    }

    fn check_approval_inner(
        &self,
        tool: &ToolApprovalRequestData,
        mcp_tool: Option<&Tool>,
        mcp_registry: Option<&crate::mcp::connection::McpServerRegistry>,
    ) -> ApprovalDecision {
        if self.options.auto_approval_enabled != Some(true) {
            return ApprovalDecision::Ask;
        }

        let risk_level =
            ToolRiskLevel::parse_case_insensitive(tool.risk_level.as_deref().unwrap_or("write"));

        if let Ok(op) = extract_file_operation(&tool.tool_name, risk_level, &tool.parameters) {
            let paths = extract_file_paths(&tool.parameters);
            if granted(self.options.path_grants.as_deref(), &paths, &op) {
                return ApprovalDecision::Approve;
            }
        }
        if let Some(command) = tool.parameters.get("command").and_then(|v| v.as_str()) {
            let (reads, writes) = extract_shell_file_paths(command);
            if granted(
                self.options.path_grants.as_deref(),
                &reads,
                &FileOperationType::Read,
            ) && granted(
                self.options.path_grants.as_deref(),
                &writes,
                &FileOperationType::Write,
            ) && (!reads.is_empty() || !writes.is_empty())
            {
                return ApprovalDecision::Approve;
            }
        }

        if let Some(ref fp) = self.options.file_permissions {
            if let Ok(op) = extract_file_operation(&tool.tool_name, risk_level, &tool.parameters) {
                let paths = extract_file_paths(&tool.parameters);
                if !paths.is_empty() && paths.iter().any(|p| !check_file_permission(p, &op, fp)) {
                    // Sensitive or protected files (e.g. .env, *.pem,
                    // secrets/**) must be routed through human review rather
                    // than hard-denied: editing them is often legitimate
                    // (the user asked the agent to change .env), it just
                    // needs explicit sign-off. Reserve the hard `Deny` for
                    // write-protected files guarded by the protect_controller
                    // below, which are never meant to be edited at all.
                    return ApprovalDecision::Ask;
                }
            }
            if let Some(command) = tool.parameters.get("command").and_then(|v| v.as_str()) {
                let (reads, writes) = extract_shell_file_paths(command);
                let write_blocked = writes
                    .iter()
                    .any(|p| !check_file_permission(p, &FileOperationType::Write, fp));
                let read_blocked = reads
                    .iter()
                    .any(|p| !check_file_permission(p, &FileOperationType::Read, fp));
                if write_blocked || read_blocked {
                    return ApprovalDecision::Ask;
                }
            }
        }

        // Tool-name whitelists run after file policy on purpose: a broad
        // name pattern must never silently skip sensitive-path review.
        if let Some(ref patterns) = self.options.auto_approve_patterns {
            if !patterns.is_empty() {
                let matched = patterns.iter().any(|p| {
                    if let Ok(glob) = globset::GlobBuilder::new(p).case_insensitive(true).build() {
                        glob.compile_matcher().is_match(&tool.tool_name)
                    } else {
                        false
                    }
                });
                if matched {
                    return ApprovalDecision::Approve;
                }
            }
        }

        if let Some(ref pc) = self.protect_controller {
            if let Ok(op) = extract_file_operation(&tool.tool_name, risk_level, &tool.parameters) {
                if (op == FileOperationType::Write || op == FileOperationType::Delete)
                    && self.options.allow_write_protected != Some(true)
                    && extract_file_paths(&tool.parameters)
                        .iter()
                        .any(|p| pc.is_write_protected(p))
                {
                    return ApprovalDecision::Deny("File is write-protected".to_string());
                }
            }
        }

        match risk_level {
            Some(ToolRiskLevel::ReadOnly) => {
                let cat = self.options.categories.as_ref();
                let allow = cat.and_then(|c| c.always_allow_read_only).unwrap_or(true);
                if allow {
                    ApprovalDecision::Approve
                } else {
                    ApprovalDecision::Ask
                }
            }
            Some(ToolRiskLevel::Write) => {
                let cat_allow = self
                    .options
                    .categories
                    .as_ref()
                    .and_then(|c| c.always_allow_write)
                    .unwrap_or(false);
                if cat_allow || self.options.security_preset == Some(SecurityPreset::Permissive) {
                    ApprovalDecision::Approve
                } else {
                    ApprovalDecision::Ask
                }
            }
            Some(ToolRiskLevel::Execute) => {
                let cat_allow = self
                    .options
                    .categories
                    .as_ref()
                    .and_then(|c| c.always_allow_execute)
                    .unwrap_or(false);
                if cat_allow {
                    handle_execute_command_approval(&self.options, tool)
                } else if self.options.security_preset == Some(SecurityPreset::Permissive) {
                    ApprovalDecision::Approve
                } else {
                    ApprovalDecision::Ask
                }
            }
            Some(ToolRiskLevel::Mcp) => {
                handle_mcp_approval(&self.options, tool, mcp_tool, mcp_registry)
            }
            Some(ToolRiskLevel::Network) => {
                if self
                    .options
                    .categories
                    .as_ref()
                    .and_then(|c| c.always_allow_network)
                    == Some(true)
                {
                    let mut domains = tool.resolved_domains.clone().unwrap_or_default();
                    if let Some(domain) = extract_domain(tool) {
                        domains.push(domain);
                    }
                    if domains.is_empty() {
                        return ApprovalDecision::Ask;
                    }
                    let denied_rules = self
                        .options
                        .network
                        .as_ref()
                        .and_then(|n| n.denied_domains.as_ref());
                    if let Some(domain) = domains.iter().find(|domain| {
                        denied_rules.is_some_and(|rules| {
                            rules.iter().any(|rule| domain_matches(domain, rule))
                        })
                    }) {
                        return ApprovalDecision::Deny(format!("Domain {} is in denylist", domain));
                    }
                    let allowed = self
                        .options
                        .network
                        .as_ref()
                        .and_then(|n| n.allowed_domains.as_ref());
                    if let Some(allowed) = allowed {
                        if !allowed.is_empty()
                            && !domains.iter().all(|domain| {
                                allowed.iter().any(|rule| domain_matches(domain, rule))
                            })
                        {
                            return ApprovalDecision::Ask;
                        }
                    }
                    ApprovalDecision::Approve
                } else {
                    ApprovalDecision::Ask
                }
            }
            Some(ToolRiskLevel::System) => ApprovalDecision::Ask,
            Some(ToolRiskLevel::Interaction) => {
                let allow = self
                    .options
                    .categories
                    .as_ref()
                    .and_then(|c| c.always_allow_interaction)
                    .unwrap_or(true);
                if allow {
                    ApprovalDecision::Approve
                } else {
                    ApprovalDecision::Ask
                }
            }
            None => ApprovalDecision::Ask,
        }
    }

    /// Recheck an approval response that changed the tool arguments.
    ///
    /// A human decision applies to the parameters it was shown. Changed
    /// parameters must still satisfy the same automatic policy; anything
    /// that would ask or deny again is rejected instead of starting a second
    /// interaction for arguments the responder never saw.
    pub fn recheck_edited_parameters(
        &self,
        request: &ToolApprovalRequestData,
        mcp_tool: Option<&Tool>,
        mcp_registry: Option<&crate::mcp::connection::McpServerRegistry>,
        edited_parameters: Option<&serde_json::Value>,
    ) -> Result<(), String> {
        let Some(edited) = edited_parameters else {
            return Ok(());
        };
        if edited == &request.parameters {
            return Ok(());
        }
        let mut candidate = request.clone();
        candidate.parameters = edited.clone();
        match self.check_approval(&candidate, mcp_tool, mcp_registry) {
            ApprovalDecision::Approve => Ok(()),
            ApprovalDecision::Deny(reason) => {
                Err(format!("edited parameters rejected by policy: {reason}"))
            }
            ApprovalDecision::Ask => {
                Err("edited parameters require a new approval request".to_string())
            }
        }
    }

    pub fn record_response(
        &self,
        batch: &mut ToolBatch,
        tool_call_id: &str,
        response: ToolApprovalResponseData,
    ) {
        batch.results.insert(tool_call_id.to_string(), response);
    }

    pub fn is_batch_complete(&self, batch: &ToolBatch) -> bool {
        batch.results.len() == batch.pending.len()
    }

    pub fn get_approval_result(
        &self,
        batch: &ToolBatch,
        tool_call_id: &str,
    ) -> Option<ToolApprovalResult> {
        batch.results.get(tool_call_id).map(|r| ToolApprovalResult {
            approved: r.approved,
            tool_call_id: tool_call_id.to_string(),
            edited_parameters: r.edited_parameters.clone(),
            rejection_reason: r.rejection_reason.clone(),
        })
    }

    pub fn risk_level_from_str(level: &str) -> Option<ToolRiskLevel> {
        match level {
            "read_only" => Some(ToolRiskLevel::ReadOnly),
            "write" => Some(ToolRiskLevel::Write),
            "execute" => Some(ToolRiskLevel::Execute),
            "mcp" => Some(ToolRiskLevel::Mcp),
            "network" => Some(ToolRiskLevel::Network),
            "system" => Some(ToolRiskLevel::System),
            "interaction" => Some(ToolRiskLevel::Interaction),
            _ => None,
        }
    }
}

impl Default for ToolApprovalCoordinator {
    fn default() -> Self {
        Self::with_defaults()
    }
}

fn handle_execute_command_approval(
    options: &ToolApprovalOptions,
    tool: &ToolApprovalRequestData,
) -> ApprovalDecision {
    if options
        .categories
        .as_ref()
        .and_then(|c| c.always_allow_execute)
        != Some(true)
    {
        return ApprovalDecision::Ask;
    }

    let command = tool
        .parameters
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    // Reuse the engine-level CommandPolicy instead of re-implementing the
    // decision here: when the approval layer derives its command settings from
    // the same ShellToolConfig (see command_approval_settings_from_shell),
    // both layers always agree.
    let allowed = options
        .command
        .as_ref()
        .and_then(|c| c.allowed_commands.clone())
        .unwrap_or_default();
    let denied = options
        .command
        .as_ref()
        .and_then(|c| c.denied_commands.clone());
    let policy = CommandPolicy::new(allowed, denied);

    match policy.decision(command) {
        CommandDecision::AutoApprove => ApprovalDecision::Approve,
        CommandDecision::AutoDeny => {
            ApprovalDecision::Deny("Command is in denylist or not in allowlist".to_string())
        }
        CommandDecision::AskUser => ApprovalDecision::Ask,
    }
}

/// Derive the command approval settings for [`ToolApprovalOptions`] from a
/// [`ShellToolConfig`], so the approval layer and the engine baseline share
/// the same allow/deny lists (single config source, no double-source drift).
pub fn command_approval_settings_from_shell(config: &ShellToolConfig) -> CommandApprovalSettings {
    CommandApprovalSettings {
        allowed_commands: Some(config.allowed_commands.clone()),
        denied_commands: config.denied_commands.clone(),
    }
}
