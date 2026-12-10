//! Validated browser-use configuration.
//!
//! The section is fail-closed: nothing is registered while `enabled` is
//! false, and the defaults keep every widening choice explicit. Unlike the
//! desktop computer backend there is no bearer token, no proxy and no
//! telemetry switch here: the browser binary is spawned locally and has
//! none of those capabilities.

use serde::{Deserialize, Serialize};

use crate::component::ComponentRequest;

/// Default browser executable, resolved through the component store before
/// falling back to `PATH`.
pub const DEFAULT_BROWSER_BINARY: &str = "ego-browser";
/// Default component store id providing the browser executable.
pub const DEFAULT_BROWSER_COMPONENT: &str = "ego-browser";
/// Default per-script execution bound in milliseconds. Page loads and waits
/// make browser scripts slower than single desktop clicks.
pub const DEFAULT_BROWSER_CALL_TIMEOUT_MS: u64 = 120_000;
/// Default bound for the startup probe in milliseconds.
pub const DEFAULT_BROWSER_STARTUP_TIMEOUT_MS: u64 = 30_000;
/// Default cap for one submitted script in characters. The protocol accepts
/// far more, but a script this large is a context bug, not a task.
pub const DEFAULT_BROWSER_SCRIPT_MAX_CHARS: usize = 256_000;
/// Default cap for captured stdout in characters.
pub const DEFAULT_BROWSER_STDOUT_MAX_CHARS: usize = 32_000;

/// How often a human is asked before a gated browser call runs. Only two
/// levels are meaningful for free-form scripts: ask every time, or remember
/// one grant for the whole execution. A per-target level has no stable
/// target identity in arbitrary JavaScript and behaves as per-call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BrowserGrantScope {
    /// Ask on every gated call. The conservative default.
    #[default]
    PerCall,
    /// Ask once per execution for the whole browser service.
    #[serde(alias = "per_execution")]
    PerExecution,
}

impl BrowserGrantScope {
    /// Stable spelling used in logs and tool metadata.
    pub fn as_str(self) -> &'static str {
        match self {
            BrowserGrantScope::PerCall => "per_call",
            BrowserGrantScope::PerExecution => "per_execution",
        }
    }
}

/// Validated browser-use configuration, mirrored from `[browser]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowserConfig {
    /// Master switch. Nothing is registered while false.
    pub enabled: bool,
    /// Whether an enabled but unreachable backend fails startup. A false
    /// value degrades to "no browser tools plus a warning".
    pub required: bool,
    /// Browser executable. An absolute path pins the binary; a bare name is
    /// a fallback used only when the component store cannot answer.
    pub binary: String,
    /// Component store id providing the executable. Empty disables the store.
    pub component: String,
    /// Pinned executable version; absent follows the store pointer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component_version: Option<String>,
    /// Refuse the bare-name fallback.
    pub require_component: bool,
    /// Named browser service for `--ego-server-name`. Absent uses the
    /// default service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    /// How often a human is asked before a gated browser call runs.
    pub grant_scope: BrowserGrantScope,
    /// Per-script execution bound in milliseconds.
    pub call_timeout_ms: u64,
    /// Startup probe bound in milliseconds.
    pub startup_timeout_ms: u64,
    /// Largest accepted script in characters.
    pub script_max_chars: usize,
    /// Largest captured stdout in characters before truncation.
    pub stdout_max_chars: usize,
}

impl Default for BrowserConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            required: true,
            binary: DEFAULT_BROWSER_BINARY.to_string(),
            component: DEFAULT_BROWSER_COMPONENT.to_string(),
            component_version: None,
            require_component: false,
            server_name: None,
            grant_scope: BrowserGrantScope::PerCall,
            call_timeout_ms: DEFAULT_BROWSER_CALL_TIMEOUT_MS,
            startup_timeout_ms: DEFAULT_BROWSER_STARTUP_TIMEOUT_MS,
            script_max_chars: DEFAULT_BROWSER_SCRIPT_MAX_CHARS,
            stdout_max_chars: DEFAULT_BROWSER_STDOUT_MAX_CHARS,
        }
    }
}

impl BrowserConfig {
    /// Fail-closed validation shared by every config source.
    pub fn validate(&self) -> Result<(), String> {
        if self.binary.trim().is_empty() {
            return Err("browser binary must not be blank".to_string());
        }
        if self.call_timeout_ms < 1 {
            return Err("browser callTimeoutMs must be at least 1".to_string());
        }
        if self.startup_timeout_ms < 1 {
            return Err("browser startupTimeoutMs must be at least 1".to_string());
        }
        if self.script_max_chars < 1 {
            return Err("browser scriptMaxChars must be at least 1".to_string());
        }
        if self.stdout_max_chars < 1 {
            return Err("browser stdoutMaxChars must be at least 1".to_string());
        }
        if let Some(name) = self.server_name.as_deref() {
            if name.trim().is_empty() {
                return Err("browser serverName must not be blank".to_string());
            }
            if name.trim().len() > 64
                || !name
                    .trim()
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.')
            {
                return Err(
                    "browser serverName must be up to 64 ASCII letters, digits, '-', '_' or '.'"
                        .to_string(),
                );
            }
        }
        self.validate_component()?;
        Ok(())
    }

    fn validate_component(&self) -> Result<(), String> {
        let component = self.component.trim();
        if component.is_empty() {
            if self.require_component {
                return Err("browser requireComponent needs a component id to resolve".to_string());
            }
            if self.component_version.is_some() {
                return Err("browser componentVersion needs a component id".to_string());
            }
            return Ok(());
        }
        crate::component::validate_id(component).map_err(|error| error.to_string())?;
        if let Some(version) = self.component_version.as_deref() {
            let trimmed = version.trim();
            if trimmed.is_empty() {
                return Err("browser componentVersion must not be blank".to_string());
            }
            crate::component::validate_version(trimmed).map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    /// Component request describing where the browser executable comes from.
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
}

/// Whether the configured binary pins an executable path. Absolute paths
/// and Windows drive spellings count as pinned; bare names fall back to
/// the component store or `PATH`.
fn is_pinned_binary_path(raw: &str) -> bool {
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

/// Translate a `C:\...` spelling to its WSL interop view when present.
fn translate_windows_binary_path(raw: &str) -> Option<std::path::PathBuf> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_stay_disabled() {
        let config = BrowserConfig::default();
        assert!(!config.enabled);
        assert!(config.required);
        assert_eq!(config.binary, "ego-browser");
        assert_eq!(config.grant_scope, BrowserGrantScope::PerCall);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn timeouts_and_caps_must_be_positive() {
        for mutate in [
            |config: &mut BrowserConfig| config.call_timeout_ms = 0,
            |config: &mut BrowserConfig| config.startup_timeout_ms = 0,
            |config: &mut BrowserConfig| config.script_max_chars = 0,
            |config: &mut BrowserConfig| config.stdout_max_chars = 0,
        ] {
            let mut config = BrowserConfig::default();
            mutate(&mut config);
            assert!(config.validate().is_err());
        }
    }

    #[test]
    fn server_name_follows_the_cli_spelling_rules() {
        let mut config = BrowserConfig {
            server_name: Some("  ".to_string()),
            ..BrowserConfig::default()
        };
        assert!(config.validate().is_err());
        config.server_name = Some("app-a".to_string());
        assert!(config.validate().is_ok());
        config.server_name = Some("has space".to_string());
        assert!(config.validate().is_err());
    }

    #[test]
    fn windows_drive_paths_count_as_pinned() {
        let request = BrowserConfig {
            binary: r"C:\Users\Administrator\.local\share\ego\active_version_dir\ego-browser.exe"
                .to_string(),
            component: String::new(),
            ..BrowserConfig::default()
        }
        .component_request();
        assert!(request.path_override.is_some());
    }

    #[test]
    fn grant_scope_spelling_is_stable() {
        assert_eq!(BrowserGrantScope::PerCall.as_str(), "per_call");
        assert_eq!(BrowserGrantScope::PerExecution.as_str(), "per_execution");
    }
}
