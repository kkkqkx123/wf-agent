//! Validated computer-use configuration.
//!
//! The section is fail-closed: nothing is registered until `enabled` is true,
//! and every field that can widen reach (extra tools, unrestricted driver
//! permission mode, foreground input escalation) defaults to the narrow side.
//!
//! Ownership boundary with the tool engine: this struct owns the transport
//! half (backend, binary, endpoint, credentials, timeouts) and only carries
//! tool-surface intent (reveal/deny lists, grant scope, observation policy,
//! cost budget) as read-only input. Interpretation lives in the engine
//! (`wf-tools` exposure table, approval gate, session and effect handling);
//! this crate never builds a tool definition and never decides exposure.

use serde::{Deserialize, Serialize};

use wf_types::Metadata;

use crate::component::ComponentRequest;

/// Default logical MCP server name for the desktop driver.
pub const DEFAULT_COMPUTER_SERVER_NAME: &str = "computer";
/// Default driver executable name, resolved through the component store
/// before falling back to `PATH`.
pub const DEFAULT_COMPUTER_BINARY: &str = "cua-driver";
/// Default component store id providing the driver executable.
pub const DEFAULT_COMPUTER_COMPONENT: &str = "cua-driver";
/// Default per-call bound in milliseconds.
pub const DEFAULT_COMPUTER_CALL_TIMEOUT_MS: u64 = 60_000;
/// Default handshake bound in milliseconds.
pub const DEFAULT_COMPUTER_STARTUP_TIMEOUT_MS: u64 = 30_000;
/// Default point at which a driver session is probed before reuse, in
/// milliseconds. Kept below the driver's idle TTL so a live session is
/// renewed instead of discovered dead mid-call.
pub const DEFAULT_COMPUTER_SESSION_IDLE_RENEWAL_MS: u64 = 240_000;
/// The driver reclaims an idle session after five minutes.
pub const DRIVER_SESSION_IDLE_TTL_MS: u64 = 300_000;
/// Renewal must stay strictly below the driver TTL to leave room for a probe.
pub const MAX_COMPUTER_SESSION_IDLE_RENEWAL_MS: u64 = DRIVER_SESSION_IDLE_TTL_MS - 1;

/// How the driver is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ComputerBackend {
    /// Spawn `cua-driver mcp` as a stdio child process on this machine.
    #[default]
    Desktop,
    /// Connect to an already reachable MCP `/mcp` endpoint.
    #[serde(alias = "remote", alias = "http")]
    Container,
}

impl ComputerBackend {
    /// Stable spelling used in logs and status snapshots.
    pub fn as_str(self) -> &'static str {
        match self {
            ComputerBackend::Desktop => "desktop",
            ComputerBackend::Container => "container",
        }
    }
}

/// Driver-side permission mode injected through the environment.
///
/// The driver also accepts `unrestricted`; it is deliberately not modelled
/// here because it disables the daemon's own consent checks. Reach it only by
/// starting the driver outside this integration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ComputerPermissionMode {
    /// Driver defaults: policy checks with per-action consent.
    #[default]
    Standard,
    /// Narrowed scope declared by the policy file.
    Bounded,
}

impl ComputerPermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ComputerPermissionMode::Standard => "standard",
            ComputerPermissionMode::Bounded => "bounded",
        }
    }
}

/// How often a human is asked before a gated desktop call runs.
///
/// Desktop agents need many gated calls per task; asking on every one makes a
/// 20-step task unusable. The wider scopes trade some consent granularity for
/// a workable flow and are opt-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ComputerGrantScope {
    /// Ask on every gated call. The conservative default.
    #[default]
    PerCall,
    /// Once per execution for a given target (pid + window id).
    PerTarget,
    /// Once per execution for the whole desktop.
    PerExecution,
}

impl ComputerGrantScope {
    pub fn as_str(self) -> &'static str {
        match self {
            ComputerGrantScope::PerCall => "per_call",
            ComputerGrantScope::PerTarget => "per_target",
            ComputerGrantScope::PerExecution => "per_execution",
        }
    }
}

/// Whether observations carry screenshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ComputerTextMode {
    /// Let the driver return screenshots; whether an image actually reaches
    /// the model is decided by the codec that builds the wire request. The
    /// framework has no per-request model-capability filter, and adding one at
    /// assembly time would guess wrong for codecs that can carry images in a
    /// tool result. This is the default.
    #[default]
    Auto,
    /// Request text-only observations from the driver and replace any image
    /// with a placeholder before the codec sees it.
    Always,
    /// Force screenshots on even where a deployment default would suppress
    /// them. Kept as the explicit opt-in for image-capable endpoints.
    Never,
}

/// Whether a configured binary path is an absolute executable path.
///
/// Accepts the host form plus the Windows drive-letter form so a value
/// pasted from Windows docs (`C:\...\cua-driver.exe`) is still treated as
/// a pinned path instead of a bare name. On Unix the Windows form is
/// translated to its `/mnt/<drive>/...` counterpart when that file exists,
/// which is the layout WSL interop exposes for a host install.
pub(crate) fn is_pinned_binary_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if std::path::Path::new(trimmed).is_absolute() {
        return true;
    }
    let bytes = trimmed.as_bytes();
    bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

pub(crate) fn translate_windows_binary_path(raw: &str) -> Option<std::path::PathBuf> {
    #[cfg(unix)]
    {
        let trimmed = raw.trim();
        let bytes = trimmed.as_bytes();
        if bytes.len() > 2
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
        {
            let drive = (bytes[0] as char).to_ascii_lowercase();
            let tail = trimmed[2..].replace('\\', "/");
            let candidate = std::path::PathBuf::from(format!("/mnt/{drive}{tail}"));
            if candidate.is_absolute() {
                return Some(candidate);
            }
        }
        None
    }
    #[cfg(not(unix))]
    {
        let _ = raw;
        None
    }
}

/// Validated computer-use configuration, mirrored from `[computer]`.
///
/// Transport fields are owned here. The tool-surface fields (`reveal_tools`,
/// `deny_tools`, `grant_scope`, `text_only`, `cost_budget_tokens`) are intent
/// declared by the operator and interpreted by the engine; this struct only
/// validates their shape and answers narrow predicates for the caller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComputerConfig {
    /// Master switch. Nothing is registered while false.
    pub enabled: bool,
    /// Whether an enabled but unreachable driver fails startup. A false
    /// value degrades to "no computer tools plus a warning".
    pub required: bool,
    /// Transport selection.
    pub backend: ComputerBackend,
    /// Driver executable. An absolute path pins the binary; a bare name is a
    /// fallback used only when the component store cannot answer.
    pub binary: String,
    /// Component store id providing the driver. Empty disables the store.
    pub component: String,
    /// Pinned driver version; absent follows the store pointer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component_version: Option<String>,
    /// Refuse the bare-name fallback.
    pub require_component: bool,
    /// `/mcp` endpoint for the container backend.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Environment variable holding the bearer token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_env: Option<String>,
    /// File holding the bearer token. Read once at assembly.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_file: Option<String>,
    /// Logical MCP server name, kept apart from the generic `mcp_*`
    /// namespace so the two never register the same tool twice.
    pub server_name: String,
    /// Driver policy file forwarded by environment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy_file: Option<String>,
    /// Driver permission mode.
    pub permission_mode: ComputerPermissionMode,
    /// Allow the driver's `unrestricted` mode. False keeps the guard
    /// environment variable pinned.
    pub allow_unrestricted: bool,
    /// Screenshot policy. Tool-surface intent: the engine decides how the
    /// observation is shaped for the model, this value only declares it.
    pub text_only: ComputerTextMode,
    /// Send product telemetry from the driver. Off by default: a desktop
    /// agent already holds screen content and the host operator has not asked
    /// to report anything. Enabling it is an explicit opt-in.
    pub telemetry: bool,
    /// How often a human is asked before a gated desktop call runs.
    /// Tool-surface intent: the engine injects it as approval metadata and
    /// the approval gate decides; this value only declares it.
    pub grant_scope: ComputerGrantScope,
    /// Tools revealing entries the exposure table hides. This is the only way
    /// to reach a hidden tool. Not a whitelist: a tool absent from this list
    /// is still exposed when the table says so, and `deny_tools` wins over it.
    /// The engine owns the exposure decision; this list is read-only input.
    #[serde(default)]
    pub reveal_tools: Vec<String>,
    /// Tools removed from the exposure table. Deny wins over `reveal_tools`.
    /// The engine drops them before registration; this list is read-only input.
    #[serde(default)]
    pub deny_tools: Vec<String>,
    /// Probe a session before reuse once it is this old, in milliseconds.
    pub session_idle_renewal_ms: u64,
    /// Per-call bound in milliseconds.
    pub call_timeout_ms: u64,
    /// Handshake bound in milliseconds.
    pub startup_timeout_ms: u64,
    /// Route-only HTTP proxy for the container transport. Absent keeps the
    /// environment proxy behavior; never carries credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    /// Hosts bypassing `proxy`, same spelling as `NO_PROXY`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_proxy: Option<Vec<String>>,
    /// Optional assembly-time cost budget in tokens. Exceeding it only
    /// warns; it never blocks registration. Tool-surface intent observed by
    /// the bootstrap log, not a transport limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_budget_tokens: Option<u64>,
}

impl Default for ComputerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            required: true,
            backend: ComputerBackend::Desktop,
            binary: DEFAULT_COMPUTER_BINARY.to_string(),
            component: DEFAULT_COMPUTER_COMPONENT.to_string(),
            component_version: None,
            require_component: false,
            url: None,
            token_env: None,
            token_file: None,
            server_name: DEFAULT_COMPUTER_SERVER_NAME.to_string(),
            policy_file: None,
            permission_mode: ComputerPermissionMode::Standard,
            allow_unrestricted: false,
            text_only: ComputerTextMode::Auto,
            telemetry: false,
            grant_scope: ComputerGrantScope::PerCall,
            reveal_tools: Vec::new(),
            deny_tools: Vec::new(),
            session_idle_renewal_ms: DEFAULT_COMPUTER_SESSION_IDLE_RENEWAL_MS,
            call_timeout_ms: DEFAULT_COMPUTER_CALL_TIMEOUT_MS,
            startup_timeout_ms: DEFAULT_COMPUTER_STARTUP_TIMEOUT_MS,
            proxy: None,
            no_proxy: None,
            cost_budget_tokens: None,
        }
    }
}

impl ComputerConfig {
    /// Fail-closed validation shared by every config source.
    pub fn validate(&self) -> Result<(), String> {
        if self.server_name.trim().is_empty() {
            return Err("computer serverName must not be blank".to_string());
        }
        if self.call_timeout_ms < 1 {
            return Err("computer callTimeoutMs must be at least 1".to_string());
        }
        if self.startup_timeout_ms < 1 {
            return Err("computer startupTimeoutMs must be at least 1".to_string());
        }
        if self.session_idle_renewal_ms < 1 {
            return Err("computer sessionIdleRenewalMs must be at least 1".to_string());
        }
        if self.session_idle_renewal_ms > MAX_COMPUTER_SESSION_IDLE_RENEWAL_MS {
            return Err(format!(
                "computer sessionIdleRenewalMs must stay below the driver's session idle TTL \
                 ({DRIVER_SESSION_IDLE_TTL_MS}ms)"
            ));
        }
        if let Some(name) = self.token_env.as_deref() {
            if name.trim().is_empty() {
                return Err("computer tokenEnv must not be blank".to_string());
            }
        }
        if let Some(path) = self.token_file.as_deref() {
            if path.trim().is_empty() {
                return Err("computer tokenFile must not be blank".to_string());
            }
        }
        if let Some(path) = self.policy_file.as_deref() {
            let path = path.trim();
            if path.is_empty() {
                return Err("computer policyFile must not be blank".to_string());
            }
            // A desktop driver reads the policy file from this host: a missing
            // or unreadable file is a configuration error, not a driver error.
            // For a remote driver the path is meaningful only on the other
            // side, so checking it here would reject a valid configuration.
            if self.backend == ComputerBackend::Desktop {
                let path = std::path::Path::new(path);
                match std::fs::metadata(path) {
                    Err(error) => {
                        return Err(format!(
                            "computer policyFile is not readable ({}): {}",
                            error,
                            path.display()
                        ))
                    }
                    Ok(meta) if !meta.is_file() => {
                        return Err(format!(
                            "computer policyFile is not a file: {}",
                            path.display()
                        ))
                    }
                    Ok(_) => {}
                }
            }
        }
        if self.reveal_tools.iter().any(|name| name.trim().is_empty()) {
            return Err("computer revealTools must not contain blanks".to_string());
        }
        if self.deny_tools.iter().any(|name| name.trim().is_empty()) {
            return Err("computer denyTools must not contain blanks".to_string());
        }
        if let Some(proxy) = self.proxy.as_deref() {
            if proxy.trim().is_empty() {
                return Err("computer proxy must not be blank".to_string());
            }
        }
        if let Some(no_proxy) = self.no_proxy.as_deref() {
            if no_proxy.iter().any(|host| host.trim().is_empty()) {
                return Err("computer noProxy must not contain blanks".to_string());
            }
        }
        if let Some(budget) = self.cost_budget_tokens {
            if budget < 1 {
                return Err("computer costBudgetTokens must be at least 1".to_string());
            }
        }
        self.validate_component()?;
        match self.backend {
            ComputerBackend::Desktop => {
                if self.binary.trim().is_empty() {
                    return Err(
                        "computer binary must not be blank for the desktop backend".to_string()
                    );
                }
            }
            ComputerBackend::Container => {
                let url = self.url.as_deref().map(str::trim).unwrap_or_default();
                if url.is_empty() {
                    return Err("computer url is required for the container backend".to_string());
                }
                if !(url.starts_with("http://") || url.starts_with("https://")) {
                    return Err("computer url must start with http:// or https://".to_string());
                }
            }
        }
        Ok(())
    }

    fn validate_component(&self) -> Result<(), String> {
        let component = self.component.trim();
        if component.is_empty() {
            if self.require_component {
                return Err("computer requireComponent needs a component id to resolve".to_string());
            }
            if self.component_version.is_some() {
                return Err("computer componentVersion needs a component id".to_string());
            }
            return Ok(());
        }
        crate::component::validate_id(component).map_err(|error| error.to_string())?;
        if let Some(version) = self.component_version.as_deref() {
            let trimmed = version.trim();
            if trimmed.is_empty() {
                return Err("computer componentVersion must not be blank".to_string());
            }
            crate::component::validate_version(trimmed).map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    /// Component request describing where the driver executable comes from.
    pub fn component_request(&self) -> ComponentRequest {
        let binary = self.binary.trim();
        let path_override = if is_pinned_binary_path(binary) {
            if let Some(translated) = translate_windows_binary_path(binary) {
                if std::fs::metadata(&translated).is_ok() {
                    Some(translated)
                } else {
                    Some(std::path::PathBuf::from(binary))
                }
            } else {
                Some(std::path::PathBuf::from(binary))
            }
        } else {
            None
        };
        ComponentRequest {
            id: self.component.trim().to_string(),
            version: self
                .component_version
                .as_deref()
                .map(str::trim)
                .filter(|version| !version.is_empty())
                .map(str::to_string),
            path_override,
            fallback_binary: binary.to_string(),
            require_store: self.require_component,
            auto_install: false,
            verify: crate::component::verify_from_env(),
        }
    }

    /// Whether the driver executable must be resolved. The container backend
    /// connects by URL and needs none.
    pub fn binary_required(&self) -> bool {
        self.backend == ComputerBackend::Desktop
    }

    /// Arguments after the executable for `cua-driver mcp`.
    pub fn stdio_args(&self) -> Vec<String> {
        let mut args = vec!["mcp".to_string()];
        if self.text_only == ComputerTextMode::Always {
            args.push("--text-only".to_string());
        }
        args
    }

    /// Environment handed to the driver: policy, permission mode and the
    /// guard that keeps the driver from escalating itself.
    pub fn driver_env(&self) -> Metadata {
        let mut env = Metadata::new();
        if let Some(path) = self.policy_file.as_deref().map(str::trim) {
            if !path.is_empty() {
                env.insert(
                    "CUA_DRIVER_POLICY_FILE".to_string(),
                    serde_json::Value::String(path.to_string()),
                );
            }
        }
        env.insert(
            "CUA_DRIVER_PERMISSION_MODE".to_string(),
            serde_json::Value::String(self.permission_mode.as_str().to_string()),
        );
        if !self.allow_unrestricted {
            env.insert(
                "CUA_DRIVER_DISABLE_UNRESTRICTED".to_string(),
                serde_json::Value::String("1".to_string()),
            );
        }
        if !self.telemetry {
            // `DO_NOT_TRACK` is the cross-tool opt-out the driver honours in
            // preference to its own switch. Sending nothing would leave the
            // driver's default-on telemetry running, which a desktop agent
            // must not do implicitly. `telemetry status` still reports the
            // persisted preference, not this per-process suppression, so an
            // operator reading `enabled (source: default)` is seeing the
            // stored default rather than proof that events are sent.
            env.insert(
                "DO_NOT_TRACK".to_string(),
                serde_json::Value::String("1".to_string()),
            );
            // Companion toggle observed in the shipped binary alongside
            // `DO_NOT_TRACK`; unknown names are ignored by older drivers,
            // so setting both only ever suppresses more, never less.
            env.insert(
                "CUA_TELEMETRY".to_string(),
                serde_json::Value::String("0".to_string()),
            );
        }
        env
    }

    /// Whether a discovered tool survives the configured allow/deny lists.
    /// Deny wins over allow, and neither list widens the exposure table on
    /// its own.
    pub fn tool_allowed(&self, name: &str) -> bool {
        !self.deny_tools.iter().any(|denied| denied.trim() == name)
    }

    /// Whether the operator explicitly revealed a tool the exposure table
    /// hides.
    pub fn tool_explicitly_allowed(&self, name: &str) -> bool {
        self.reveal_tools
            .iter()
            .any(|allowed| allowed.trim() == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_stay_disabled_and_narrow() {
        let config = ComputerConfig::default();
        assert!(!config.enabled);
        assert!(config.required);
        assert_eq!(config.backend, ComputerBackend::Desktop);
        assert_eq!(config.permission_mode, ComputerPermissionMode::Standard);
        assert!(!config.allow_unrestricted);
        assert_eq!(config.text_only, ComputerTextMode::Auto);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn container_backend_needs_an_http_url() {
        let mut config = ComputerConfig {
            backend: ComputerBackend::Container,
            ..ComputerConfig::default()
        };
        assert!(config.validate().is_err());
        config.url = Some("ws://127.0.0.1:3211/mcp".to_string());
        assert!(config.validate().is_err());
        config.url = Some("http://127.0.0.1:3211/mcp".to_string());
        assert!(config.validate().is_ok());
        assert!(!config.binary_required());
    }

    #[test]
    fn desktop_backend_needs_a_binary() {
        let config = ComputerConfig {
            binary: "  ".to_string(),
            ..ComputerConfig::default()
        };
        assert!(config.validate().is_err());
        assert!(config.binary_required());
    }

    #[test]
    fn renewal_must_leave_room_for_a_probe() {
        let config = ComputerConfig {
            session_idle_renewal_ms: DRIVER_SESSION_IDLE_TTL_MS,
            ..ComputerConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn driver_env_pins_the_unrestricted_guard() {
        let config = ComputerConfig::default();
        let env = config.driver_env();
        assert_eq!(
            env.get("CUA_DRIVER_DISABLE_UNRESTRICTED")
                .and_then(|value| value.as_str()),
            Some("1")
        );
        assert_eq!(
            env.get("CUA_DRIVER_PERMISSION_MODE")
                .and_then(|value| value.as_str()),
            Some("standard")
        );
        let open = ComputerConfig {
            allow_unrestricted: true,
            policy_file: Some("/etc/wf/cua-policy.yaml".to_string()),
            ..ComputerConfig::default()
        };
        let env = open.driver_env();
        assert!(!env.contains_key("CUA_DRIVER_DISABLE_UNRESTRICTED"));
        assert_eq!(
            env.get("CUA_DRIVER_POLICY_FILE")
                .and_then(|value| value.as_str()),
            Some("/etc/wf/cua-policy.yaml")
        );
    }

    #[test]
    fn telemetry_is_opt_out_by_default() {
        let env = ComputerConfig::default().driver_env();
        assert_eq!(env.get("DO_NOT_TRACK").and_then(|v| v.as_str()), Some("1"));
        assert_eq!(env.get("CUA_TELEMETRY").and_then(|v| v.as_str()), Some("0"));
        let open = ComputerConfig {
            telemetry: true,
            ..ComputerConfig::default()
        };
        assert!(!open.driver_env().contains_key("DO_NOT_TRACK"));
        assert!(!open.driver_env().contains_key("CUA_TELEMETRY"));
    }

    #[test]
    fn windows_drive_paths_count_as_pinned() {
        assert!(is_pinned_binary_path(
            r"C:\Users\Administrator\cua-driver.exe"
        ));
        assert!(is_pinned_binary_path(
            "C:/Users/Administrator/cua-driver.exe"
        ));
        assert!(is_pinned_binary_path(
            "/mnt/c/Users/Administrator/cua-driver.exe"
        ));
        assert!(!is_pinned_binary_path("cua-driver"));
        assert!(!is_pinned_binary_path("  "));
        let request = ComputerConfig {
            binary: r"C:\Users\Administrator\cua-driver.exe".to_string(),
            component: String::new(),
            ..ComputerConfig::default()
        }
        .component_request();
        assert!(request.path_override.is_some());
    }

    #[test]
    fn a_missing_desktop_policy_file_is_a_config_error() {
        let config = ComputerConfig {
            policy_file: Some("/nonexistent/wf/cua-policy.yaml".to_string()),
            backend: ComputerBackend::Desktop,
            ..ComputerConfig::default()
        };
        let error = config.validate().unwrap_err();
        assert!(error.contains("policyFile"), "{error}");
        assert!(error.contains("not readable"), "{error}");
    }

    #[test]
    fn a_remote_policy_file_path_is_not_checked_locally() {
        // The file lives on the remote host; a local path check would reject
        // a perfectly valid container configuration.
        let config = ComputerConfig {
            policy_file: Some("/nonexistent/wf/cua-policy.yaml".to_string()),
            backend: ComputerBackend::Container,
            url: Some("http://127.0.0.1:9000/mcp".to_string()),
            ..ComputerConfig::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn text_only_always_requests_text_observations() {
        let config = ComputerConfig {
            text_only: ComputerTextMode::Always,
            ..ComputerConfig::default()
        };
        assert!(config.stdio_args().contains(&"--text-only".to_string()));
        assert!(!ComputerConfig::default()
            .stdio_args()
            .contains(&"--text-only".to_string()));
    }

    #[test]
    fn deny_wins_and_allow_is_explicit() {
        let config = ComputerConfig {
            reveal_tools: vec!["run_script".to_string()],
            deny_tools: vec!["kill_app".to_string()],
            ..ComputerConfig::default()
        };
        assert!(config.tool_explicitly_allowed("run_script"));
        assert!(!config.tool_explicitly_allowed("kill_app"));
        assert!(!config.tool_allowed("kill_app"));
        assert!(config.tool_allowed("click"));
    }

    #[test]
    fn proxy_and_budget_default_to_absent_and_validate() {
        let config = ComputerConfig::default();
        assert!(config.proxy.is_none());
        assert!(config.no_proxy.is_none());
        assert!(config.cost_budget_tokens.is_none());
        assert!(config.validate().is_ok());
        let blank_proxy = ComputerConfig {
            proxy: Some("  ".to_string()),
            ..ComputerConfig::default()
        };
        assert!(blank_proxy.validate().is_err());
        let blank_no_proxy = ComputerConfig {
            no_proxy: Some(vec!["example.com".to_string(), "  ".to_string()]),
            ..ComputerConfig::default()
        };
        assert!(blank_no_proxy.validate().is_err());
        let zero_budget = ComputerConfig {
            cost_budget_tokens: Some(0),
            ..ComputerConfig::default()
        };
        assert!(zero_budget.validate().is_err());
    }
}
