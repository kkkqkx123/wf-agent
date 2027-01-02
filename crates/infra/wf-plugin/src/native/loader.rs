use std::path::{Component, Path};
use std::sync::Arc;

use super::plugin::NativePlugin;
use crate::error::{PluginError, PluginResult};
use crate::manifest::PluginManifest;
use crate::plugin::Plugin;

pub fn load_native_plugin(manifest: &PluginManifest) -> PluginResult<Arc<dyn Plugin>> {
    let base_path = determine_native_base_path(manifest)?;
    load_native_plugin_at(manifest, &base_path, 0)
}

pub fn load_native_plugin_with_base(
    manifest: &PluginManifest,
    base: &Path,
) -> PluginResult<Arc<dyn Plugin>> {
    load_native_plugin_at(manifest, base, 0)
}

pub fn load_native_plugin_with_base_and_timeout(
    manifest: &PluginManifest,
    base: &Path,
    dispatch_timeout_ms: u64,
) -> PluginResult<Arc<dyn Plugin>> {
    load_native_plugin_at(manifest, base, dispatch_timeout_ms)
}

fn load_native_plugin_at(
    manifest: &PluginManifest,
    base_path: &Path,
    dispatch_timeout_ms: u64,
) -> PluginResult<Arc<dyn Plugin>> {
    validate_plugin_id(&manifest.id)?;
    validate_entry_point(&manifest.entry_point)?;

    let lib_path = base_path.join(&manifest.entry_point);

    if let (Ok(canonical_base), Ok(canonical_lib)) =
        (base_path.canonicalize(), lib_path.canonicalize())
    {
        if !canonical_lib.starts_with(&canonical_base) {
            return Err(PluginError::LoadFailed(format!(
                "native plugin path traversal denied: {:?} escapes base {:?}",
                lib_path, base_path
            )));
        }
    }

    // Native plugins run in the host process with no sandbox: the loaded
    // library shares the address space and can do anything the host can.
    // Only path containment is enforced here (plus ABI version and manifest
    // identity in `NativePlugin::new`). Restrict this backend to fully
    // trusted first-party libraries; untrusted code belongs in wasm, not in
    // an emulated lua-style sandbox around `dlopen`.
    let lib = unsafe {
        libloading::Library::new(&lib_path)
            .map_err(|e| PluginError::LoadFailed(format!("cannot load {:?}: {}", lib_path, e)))?
    };

    let plugin = NativePlugin::with_dispatch_timeout(manifest.clone(), lib, dispatch_timeout_ms)?;
    Ok(Arc::new(plugin) as Arc<dyn Plugin>)
}

fn validate_plugin_id(id: &str) -> PluginResult<()> {
    if id.is_empty() {
        return Err(PluginError::LoadFailed("plugin id is empty".into()));
    }
    if id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err(PluginError::LoadFailed(format!(
            "plugin id '{}' contains path traversal",
            id
        )));
    }
    Ok(())
}

fn validate_entry_point(entry: &str) -> PluginResult<()> {
    let path = Path::new(entry);
    if path.is_absolute() {
        return Err(PluginError::LoadFailed(format!(
            "native entry_point '{}' must be relative",
            entry
        )));
    }
    for comp in path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(PluginError::LoadFailed(format!(
                "native entry_point '{}' contains parent traversal",
                entry
            )));
        }
    }
    Ok(())
}

fn determine_native_base_path(manifest: &PluginManifest) -> PluginResult<std::path::PathBuf> {
    validate_plugin_id(&manifest.id)?;
    validate_entry_point(&manifest.entry_point)?;

    // Environment override takes precedence: operators (and smoke tests) can
    // point at a specific artifact or base directory without relying on the
    // scan-path layout.
    if let Some(override_path) = std::env::var_os("WF_PLUGIN_ARTIFACT_PATH")
        .or_else(|| std::env::var_os("WF_PLUGIN_BASE_DIR"))
        .or_else(|| std::env::var_os("WF_PLUGIN_DIR"))
    {
        let override_path = std::path::PathBuf::from(override_path);
        if override_path.is_file() {
            if let Some(parent) = override_path.parent() {
                return Ok(parent.to_path_buf());
            }
        }
        let candidate = override_path.join(&manifest.id);
        if candidate.join(&manifest.entry_point).exists() {
            return Ok(candidate);
        }
        if override_path.join(&manifest.entry_point).exists() {
            return Ok(override_path);
        }
    }

    for base in crate::engine::config::default_plugin_scan_paths() {
        let candidate = base.join(&manifest.id);
        if candidate.join(&manifest.entry_point).exists() {
            return Ok(candidate);
        }
    }

    Err(PluginError::LoadFailed(format!(
        "cannot find entry point '{}' for plugin '{}'",
        manifest.entry_point, manifest.id
    )))
}
