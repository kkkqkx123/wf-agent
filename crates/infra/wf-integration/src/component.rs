//! Component provisioning: where external executables come from.
//!
//! Two integrations in this crate spawn binaries they do not build: the
//! code-context server (supervised) and the ssh-wrapper CLI (per call).
//! Resolving them by bare name leaves the version, the install location and
//! the integrity of the file unverifiable, which turns a deployment mistake
//! into a mysterious runtime failure.
//!
//! This module owns the answer for both: a fixed-layout store, an installer
//! that fetches public release assets, a resolver that produces one absolute
//! path, and the observable status describing what was resolved. It is a
//! store, not a package manager: no dependency solving, no version ranges, no
//! implicit upgrades.

pub mod error;
pub mod install;
pub mod resolve;
pub mod store;

use serde::{Deserialize, Serialize};

pub use error::ComponentError;
pub use install::{
    artifact_name, artifact_url, host_target, parse_version_output, probe_binary_version,
    release_for, version_matches, ComponentInstaller, ReleaseDescriptor, DEFAULT_BASE_URL,
    RELEASES,
};
pub use resolve::{
    find_in_path, resolve_component, ComponentRequest, ComponentSource, ResolvedComponent,
};
pub use store::{
    compare_versions, sha256_file, validate_id, validate_version, ComponentInventory,
    ComponentStore, InstallRecord, StoreLock, BIN_DIR, CURRENT_FILE, LOCK_FILE, RECORD_FILE,
    STAGING_PREFIX,
};

/// Component id of the code-context server.
pub const CODE_CONTEXT_COMPONENT: &str = "code-context";
/// Component id of the ssh-wrapper CLI.
pub const SSH_WRAPPER_COMPONENT: &str = "ssh-wrapper";

/// Validated component keys shared by every integration that spawns an
/// external binary: which store entry provides it, which version is pinned,
/// and whether the bare-name fallback is allowed. A blank id disables the
/// store hop, which is the documented way to keep resolving by bare name;
/// every other key then has nothing to attach to.
///
/// The serialized shape stays flat (`component`, `component_version`,
/// `require_component`, `auto_install`) so configurations embedding this
/// struct keep their existing file layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentSpec {
    /// Component store id providing the binary. Empty disables the store.
    #[serde(rename = "component")]
    pub id: String,
    /// Version pinned by configuration; absent follows the store pointer.
    #[serde(rename = "component_version", skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Refuse the bare-name fallback.
    #[serde(rename = "require_component")]
    pub require_store: bool,
    /// Fetch the release at startup when the component is missing. Needs
    /// a pinned version; enabling it without a release descriptor fails
    /// loudly at install time instead of skipping silently.
    #[serde(rename = "auto_install")]
    pub auto_install: bool,
}

impl Default for ComponentSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            version: None,
            require_store: false,
            auto_install: false,
        }
    }
}

impl ComponentSpec {
    /// Assemble a validated spec from optional inputs and one section
    /// default. A declared blank id stays blank (store disabled); only an
    /// absent id falls back to the section default. Blank versions collapse
    /// to absent, matching the per-section transforms this replaces.
    pub fn from_options(
        component: Option<String>,
        version: Option<String>,
        require: Option<bool>,
        auto_install: Option<bool>,
        default_id: &str,
    ) -> Self {
        let blank_to_none = |value: Option<String>| {
            value.and_then(|text| {
                let trimmed = text.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            })
        };
        Self {
            id: component
                .map(|id| id.trim().to_string())
                .unwrap_or_else(|| default_id.to_string()),
            version: blank_to_none(version),
            require_store: require.unwrap_or(false),
            auto_install: auto_install.unwrap_or(false),
        }
    }

    /// Validate the assembled spec under one section name.
    pub fn validate(&self, section: &str) -> Result<(), String> {
        validate_component_fields(
            section,
            Some(self.id.as_str()),
            self.version.as_deref(),
            Some(self.require_store),
            Some(self.auto_install),
        )
    }

    /// Resolution request for one configured binary name: which store entry
    /// to resolve, which version is pinned, and whether the bare-name
    /// fallback is allowed.
    pub fn request(&self, binary: &str) -> ComponentRequest {
        ComponentRequest::for_configured_binary(
            &self.id,
            self.version.as_deref(),
            binary,
            self.require_store,
            self.auto_install,
        )
    }
}

/// Shared validation for the component keys of one configuration section.
/// A declared blank id disables the store, and then the other keys have
/// nothing to attach to; an absent id keeps the section default, which the
/// caller resolves before calling this with concrete values.
///
/// Implemented once so every section rejects the same misuse with the same
/// wording. Callers prefix the section name themselves.
pub fn validate_component_fields(
    section: &str,
    component: Option<&str>,
    version: Option<&str>,
    require: Option<bool>,
    auto_install: Option<bool>,
) -> Result<(), String> {
    let declared = component.is_some();
    let component = component.map(str::trim).unwrap_or("");
    if !component.is_empty() {
        validate_id(component).map_err(|error| format!("{section} {error}"))?;
    }
    if let Some(version) = version {
        let trimmed = version.trim();
        if trimmed.is_empty() {
            return Err(format!("{section} componentVersion must not be blank"));
        }
        validate_version(trimmed).map_err(|error| format!("{section} {error}"))?;
    }
    let disabled = declared && component.is_empty();
    if disabled && (require == Some(true) || version.is_some() || auto_install == Some(true)) {
        return Err(format!(
            "{section} component keys need a component id; omit them to keep the bare-name fallback"
        ));
    }
    if auto_install == Some(true) && version.is_none_or(|value| value.trim().is_empty()) {
        return Err(format!(
            "{section} autoInstall needs componentVersion: the release to fetch must be explicit"
        ));
    }
    Ok(())
}

/// Observable outcome of resolving one component, embedded in service status
/// so an operator can tell "the process is down" apart from "the material is
/// wrong".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentStatus {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub source: ComponentSource,
    /// Absolute executable path handed to the process launcher.
    pub path: String,
    pub verified: bool,
}

impl From<&ResolvedComponent> for ComponentStatus {
    fn from(resolved: &ResolvedComponent) -> Self {
        Self {
            id: resolved.id.clone(),
            requested_version: resolved.requested_version.clone(),
            version: resolved.version.clone(),
            source: resolved.source,
            path: resolved.path.display().to_string(),
            verified: resolved.verified,
        }
    }
}

/// Whether startup resolution should recompute executable checksums.
/// Opt-in because a large binary costs hundreds of milliseconds to hash and
/// install-time verification already covers the common case.
pub fn verify_from_env() -> bool {
    std::env::var("WF_COMPONENTS_VERIFY")
        .ok()
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// Plugin-scoped component id: keeps plugin-supplied binaries out of the
/// host component namespace while reusing id validation. Segments outside
/// `[a-z0-9-]` fold to `-`; an over-long result is an error, never a silent
/// truncation, so a deployment renames the backend instead of resolving a
/// different component than intended.
pub fn plugin_component_id(plugin_id: &str, name: &str) -> Result<String, ComponentError> {
    fn fold(segment: &str) -> String {
        segment
            .trim()
            .to_ascii_lowercase()
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
            .collect()
    }
    let id = format!("plugin-{}-{}", fold(plugin_id), fold(name));
    validate_id(&id).map(|_| id)
}

#[cfg(test)]
mod component_id_tests {
    use super::*;

    #[test]
    fn plugin_ids_fold_into_the_store_namespace() {
        let id = plugin_component_id("Example.Jira", "bridge").expect("folds");
        assert_eq!(id, "plugin-example-jira-bridge");
    }

    #[test]
    fn over_long_plugin_names_fail_loudly() {
        let long = "x".repeat(64);
        assert!(plugin_component_id(&long, "bridge").is_err());
    }
}
