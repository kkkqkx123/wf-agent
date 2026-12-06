//! Component resolution shared by the integrations.
//!
//! Both the supervised code-context process and the per-call remote-tool CLI
//! need the same answer: which absolute executable, at which version, from
//! where. The store location and the release host come from the environment
//! so a packaged deployment can pin them without touching the config files;
//! the per-section config says which component and which version.
//!
//! Automatic installation runs here, inside the service process, before the
//! first spawn. It is not a background updater: it only fills a hole when the
//! configuration explicitly allows it and names the version to fetch.

use std::path::PathBuf;

use tracing::{info, warn};

use wf_integration::component::{
    resolve_component, ComponentError, ComponentInstaller, ComponentRequest, ComponentStatus,
    ComponentStore, ResolvedComponent,
};

/// Resolve one component, installing the configured release first when the
/// pinned version is absent and automatic installation is enabled.
pub async fn resolve_for(request: ComponentRequest) -> Result<ResolvedComponent, String> {
    let store = ComponentStore::from_env_or(default_store_root());
    let resolved = match resolve_component(&request, &store) {
        Ok(resolved) => resolved,
        Err(error) if install_can_fix(&error, request.auto_install) => {
            let version = request.version.as_deref().ok_or_else(|| {
                format!(
                    "{error}; automatic installation needs a pinned version, set component_version"
                )
            })?;
            warn!(
                component = %request.id,
                version = %version,
                root = %store.root().display(),
                "Pinned component version is not installed; fetching the release"
            );
            let installer = ComponentInstaller::from_env(store.clone());
            installer
                .install(&request.id, version)
                .await
                .map_err(|install| format!("{error}; automatic installation failed: {install}"))?;
            resolve_component(&request, &store).map_err(|error| error.to_string())?
        }
        Err(error) => return Err(error.to_string()),
    };
    log_resolution(&resolved);
    Ok(resolved)
}

/// Observable form of a resolution, for service status.
pub fn status_of(resolved: &ResolvedComponent) -> ComponentStatus {
    ComponentStatus::from(resolved)
}

/// Whether installing the pinned release can clear this failure. A missing
/// version and a pointer that lags the pin are both "the requested build is
/// not on disk"; anything else (integrity, broken record) must not be papered
/// over with a download.
fn install_can_fix(error: &ComponentError, auto_install: bool) -> bool {
    auto_install
        && matches!(
            error,
            ComponentError::Missing { .. } | ComponentError::VersionMismatch { .. }
        )
}

/// Store root: the environment override wins, then the host-global default.
/// One store per machine is what makes the CCE version a host decision
/// instead of a per-workspace one.
pub fn default_store_root() -> PathBuf {
    wf_config::layout::default_components_root()
}

fn log_resolution(resolved: &ResolvedComponent) {
    let source = match resolved.source {
        wf_integration::ComponentSource::Config => "config",
        wf_integration::ComponentSource::Store => "store",
        wf_integration::ComponentSource::Path => "path",
    };
    info!(
        component = %resolved.id,
        requested_version = ?resolved.requested_version,
        version = ?resolved.version,
        source,
        path = %resolved.path.display(),
        verified = resolved.verified,
        "Component resolved"
    );
    if resolved.source == wf_integration::ComponentSource::Path {
        warn!(
            component = %resolved.id,
            path = %resolved.path.display(),
            "Component resolved through PATH; install it into the component store to pin the version"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn missing() -> ComponentError {
        ComponentError::Missing {
            id: "code-context".to_string(),
            version: Some("0.1.0".to_string()),
            root: PathBuf::from("/srv/components"),
        }
    }

    #[test]
    fn automatic_installation_only_covers_absent_material() {
        assert!(install_can_fix(&missing(), true));
        assert!(!install_can_fix(&missing(), false));

        let mismatch = ComponentError::VersionMismatch {
            id: "code-context".to_string(),
            requested: "0.2.0".to_string(),
            installed: "0.1.0".to_string(),
        };
        assert!(install_can_fix(&mismatch, true));

        let integrity = ComponentError::Integrity {
            id: "code-context".to_string(),
            version: "0.1.0".to_string(),
            expected: "a".to_string(),
            actual: "b".to_string(),
        };
        assert!(!install_can_fix(&integrity, true));
    }
}
