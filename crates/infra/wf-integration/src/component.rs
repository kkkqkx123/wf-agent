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
