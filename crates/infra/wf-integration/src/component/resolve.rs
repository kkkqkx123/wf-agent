//! Resolution: turn "the component we want" into one absolute executable.
//!
//! Three hops, in a fixed order, each tagged with where it came from:
//! a configured absolute path, the store pointer, then a bare name looked up
//! on `PATH`. The `PATH` hop is the only one that can silently pick a
//! different build than intended, so a deployment can forbid it entirely and
//! the resolver reports exactly which hop answered.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::error::ComponentError;
use super::store::ComponentStore;
use super::store::{validate_id, validate_version};

/// Where the resolved executable came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComponentSource {
    /// An absolute path pinned by configuration.
    Config,
    /// The component store.
    Store,
    /// A bare name resolved through `PATH`.
    Path,
}

/// One resolved component, ready to be spawned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedComponent {
    pub id: String,
    /// Version the configuration asked for, when it named one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_version: Option<String>,
    /// Version actually resolved. Absent on the `PATH` hop: an unmanaged
    /// binary has no install record to answer with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub source: ComponentSource,
    pub path: PathBuf,
    /// Whether a checksum was recomputed during this resolution.
    pub verified: bool,
}

/// What the caller wants, expressed without any store knowledge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentRequest {
    /// Store component id. Empty disables the store hop.
    pub id: String,
    /// Version pinned by configuration; absent follows the store pointer.
    pub version: Option<String>,
    /// Absolute binary path pinned by configuration. Highest priority.
    pub path_override: Option<PathBuf>,
    /// Executable name used for the `PATH` hop when the store is not
    /// authoritative.
    pub fallback_binary: String,
    /// Forbid the `PATH` hop and the absence of the store component.
    pub require_store: bool,
    /// Allow fetching the pinned release when the component is missing.
    /// Resolution itself never installs; the caller acts on `is_missing`.
    pub auto_install: bool,
    /// Recompute the executable checksum while resolving.
    pub verify: bool,
}

impl ComponentRequest {
    /// Request for one component with its conventional fallback name.
    pub fn new(id: impl Into<String>, fallback_binary: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            version: None,
            path_override: None,
            fallback_binary: fallback_binary.into(),
            require_store: false,
            auto_install: false,
            verify: false,
        }
    }

    /// Request pinned to one absolute executable path: the store and
    /// `PATH` hops are skipped, so a caller that already resolved its
    /// material (for example a plugin-supplied binary) only asks for
    /// validation of the path itself.
    pub fn for_absolute(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let fallback = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self {
            id: String::new(),
            version: None,
            path_override: Some(path),
            fallback_binary: fallback,
            require_store: false,
            auto_install: false,
            verify: false,
        }
    }

    /// Request for one configured binary name: the store id, the pinned
    /// version and the fallback policy come from configuration, while the
    /// path override follows the configured value itself. An absolute path
    /// pins the executable; a bare name leaves resolution to the store and
    /// `PATH` hops. Windows drive spellings count as pinned so a value
    /// pasted from Windows docs keeps working under WSL interop.
    pub(crate) fn for_configured_binary(
        id: &str,
        version: Option<&str>,
        binary: &str,
        require_store: bool,
        auto_install: bool,
    ) -> Self {
        Self {
            id: id.trim().to_string(),
            version: version
                .map(str::trim)
                .filter(|version| !version.is_empty())
                .map(str::to_string),
            path_override: configured_path_override(binary),
            fallback_binary: binary.trim().to_string(),
            require_store,
            auto_install,
            verify: super::verify_from_env(),
        }
    }
}

/// Whether a configured binary value pins an executable path. Absolute
/// paths and Windows drive spellings count as pinned; bare names fall back
/// to the component store or `PATH`.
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

/// Translate a `C:\...` spelling to its WSL interop view when present.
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

/// Path override for one configured binary value. A pinned value wins over
/// the store; a translated WSL view is preferred when it exists, otherwise
/// the configured spelling itself is kept and validated at resolve time.
/// Bare names yield no override so the store and `PATH` hops can answer.
pub(crate) fn configured_path_override(binary: &str) -> Option<std::path::PathBuf> {
    if !is_pinned_binary_path(binary) {
        return None;
    }
    let trimmed = binary.trim();
    if let Some(translated) = translate_windows_binary_path(trimmed) {
        if std::fs::metadata(&translated).is_ok() {
            return Some(translated);
        }
    }
    Some(std::path::PathBuf::from(trimmed))
}

/// Resolve the request against the store.
pub fn resolve_component(
    request: &ComponentRequest,
    store: &ComponentStore,
) -> Result<ResolvedComponent, ComponentError> {
    if !request.id.is_empty() {
        validate_id(&request.id)?;
    }
    if let Some(version) = request.version.as_deref() {
        validate_version(version)?;
    }

    if let Some(path) = pinned_path(request)? {
        return Ok(ResolvedComponent {
            id: request.id.clone(),
            requested_version: request.version.clone(),
            version: None,
            source: ComponentSource::Config,
            path,
            verified: false,
        });
    }

    // Only absent material falls through to the next hop: a broken or
    // tampered install and a version conflict are terminal, because falling
    // back would hide exactly the failure this layer exists to surface.
    let store_failure = if request.id.is_empty() {
        None
    } else {
        match resolve_from_store(request, store) {
            Ok(resolved) => return Ok(resolved),
            Err(error @ ComponentError::Missing { .. }) => Some(error),
            Err(error) => return Err(error),
        }
    };

    if request.require_store {
        return Err(store_failure.unwrap_or_else(|| ComponentError::Missing {
            id: request.id.clone(),
            version: request.version.clone(),
            root: store.root().to_path_buf(),
        }));
    }

    if let Some(path) = find_in_path(&request.fallback_binary) {
        return Ok(ResolvedComponent {
            id: request.id.clone(),
            requested_version: request.version.clone(),
            version: None,
            source: ComponentSource::Path,
            path,
            verified: false,
        });
    }

    Err(store_failure.unwrap_or_else(|| ComponentError::Missing {
        id: request.id.clone(),
        version: request.version.clone(),
        root: store.root().to_path_buf(),
    }))
}

fn pinned_path(request: &ComponentRequest) -> Result<Option<PathBuf>, ComponentError> {
    let Some(path) = request.path_override.as_deref() else {
        return Ok(None);
    };
    if !path.is_absolute() && !is_windows_drive_absolute(path) {
        // A relative configured value is a bare name with a directory in it;
        // leave it to the PATH hop so the source label stays truthful.
        return Ok(None);
    }
    ensure_usable(path)?;
    Ok(Some(path.to_path_buf()))
}

fn is_windows_drive_absolute(path: &std::path::Path) -> bool {
    let text = path.as_os_str().to_string_lossy();
    let bytes = text.as_bytes();
    bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn resolve_from_store(
    request: &ComponentRequest,
    store: &ComponentStore,
) -> Result<ResolvedComponent, ComponentError> {
    let installed = store.current_version(&request.id)?;
    let selected = match (request.version.as_deref(), installed.as_deref()) {
        (Some(requested), Some(current)) if requested != current => {
            // An explicit pin that disagrees with the pointer is a conflict,
            // not something to paper over by installing or ignoring.
            return Err(ComponentError::VersionMismatch {
                id: request.id.clone(),
                requested: requested.to_string(),
                installed: current.to_string(),
            });
        }
        (Some(requested), _) => requested.to_string(),
        (None, Some(current)) => current.to_string(),
        (None, None) => {
            return Err(ComponentError::Missing {
                id: request.id.clone(),
                version: None,
                root: store.root().to_path_buf(),
            });
        }
    };

    // A version name alone is not material: without its directory the
    // component is missing, and the caller may install it.
    if !store.version_root(&request.id, &selected).is_dir() {
        return Err(ComponentError::Missing {
            id: request.id.clone(),
            version: Some(selected),
            root: store.root().to_path_buf(),
        });
    }

    let path = store.executable(&request.id, &selected)?;
    let verified = if request.verify {
        store.verify(&request.id, &selected)?;
        true
    } else {
        false
    };
    Ok(ResolvedComponent {
        id: request.id.clone(),
        requested_version: request.version.clone(),
        version: Some(selected),
        source: ComponentSource::Store,
        path,
        verified,
    })
}

fn ensure_usable(path: &Path) -> Result<(), ComponentError> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) => {
            return Err(ComponentError::MissingBinary {
                path: path.to_path_buf(),
                detail: error.to_string(),
            });
        }
    };
    if !meta.is_file() {
        return Err(ComponentError::MissingBinary {
            path: path.to_path_buf(),
            detail: "path is not a regular file".to_string(),
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err(ComponentError::MissingBinary {
                path: path.to_path_buf(),
                detail: "file has no execute permission".to_string(),
            });
        }
    }
    Ok(())
}

/// Look a bare executable name up on `PATH` without spawning a helper.
/// A value carrying a path separator is checked as-is, which keeps the same
/// code path usable for an explicit relative path.
pub fn find_in_path(binary: &str) -> Option<PathBuf> {
    let trimmed = binary.trim();
    if trimmed.is_empty() {
        return None;
    }
    let has_separator = trimmed.contains('/') || trimmed.contains('\\');
    if has_separator {
        let path = PathBuf::from(trimmed);
        return ensure_usable(&path).ok().map(|_| path);
    }
    let path_var = std::env::var_os("PATH")?;
    let suffixes: &[&str] = if cfg!(windows) { &["", ".exe"] } else { &[""] };
    for dir in std::env::split_paths(&path_var) {
        for suffix in suffixes {
            let candidate = dir.join(format!("{trimmed}{suffix}"));
            if ensure_usable(&candidate).is_ok() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::store::{sha256_file, InstallRecord, BIN_DIR, RECORD_FILE};
    use std::fs;

    fn install_version(store: &ComponentStore, version: &str) {
        let root = store.version_root("code-context", version);
        fs::create_dir_all(root.join(BIN_DIR)).expect("bin");
        let binary = root.join(BIN_DIR).join("cce");
        fs::write(&binary, version).expect("write binary");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let record = InstallRecord {
            id: "code-context".to_string(),
            version: version.to_string(),
            target: "linux-x86_64".to_string(),
            binary: format!("{BIN_DIR}/cce"),
            sha256: sha256_file(&binary).expect("hash"),
            source_url: None,
            installed_at: 0,
        };
        fs::write(
            root.join(RECORD_FILE),
            serde_json::to_vec_pretty(&record).expect("record"),
        )
        .expect("write record");
    }

    fn request() -> ComponentRequest {
        ComponentRequest::new("code-context", "cce")
    }

    #[test]
    fn store_pointer_selects_the_installed_version() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = ComponentStore::new(dir.path());
        install_version(&store, "0.1.0");
        store.set_current("code-context", "0.1.0").expect("point");
        let resolved = resolve_component(&request(), &store).expect("resolve");
        assert_eq!(resolved.source, ComponentSource::Store);
        assert_eq!(resolved.version.as_deref(), Some("0.1.0"));
        assert!(resolved.path.ends_with("bin/cce"));
        assert!(!resolved.verified);
    }

    #[test]
    fn a_pin_that_disagrees_with_the_pointer_is_a_conflict() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = ComponentStore::new(dir.path());
        install_version(&store, "0.1.0");
        store.set_current("code-context", "0.1.0").expect("point");
        let mut request = request();
        request.version = Some("0.2.0".to_string());
        let error = resolve_component(&request, &store).expect_err("conflict");
        assert!(matches!(error, ComponentError::VersionMismatch { .. }));
    }

    #[test]
    fn require_store_fails_closed_instead_of_using_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = ComponentStore::new(dir.path());
        let mut request = request();
        request.require_store = true;
        let error = resolve_component(&request, &store).expect_err("missing");
        assert!(matches!(error, ComponentError::Missing { .. }));
    }

    #[test]
    fn a_pinned_version_that_is_not_installed_counts_as_missing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = ComponentStore::new(dir.path());
        let mut request = request();
        request.version = Some("0.1.0".to_string());
        let error = resolve_component(&request, &store).expect_err("missing");
        assert!(error.is_missing(), "{error}");
        assert!(error.to_string().contains("not installed"), "{error}");

        install_version(&store, "0.1.0");
        let resolved = resolve_component(&request, &store).expect("resolve");
        assert_eq!(resolved.version.as_deref(), Some("0.1.0"));
    }

    #[test]
    fn an_explicit_path_wins_over_the_store() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = ComponentStore::new(dir.path().join("components"));
        install_version(&store, "0.1.0");
        store.set_current("code-context", "0.1.0").expect("point");
        let pinned = dir.path().join("pinned-cce");
        fs::write(&pinned, "pinned").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&pinned, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let mut request = request();
        request.path_override = Some(pinned.clone());
        let resolved = resolve_component(&request, &store).expect("resolve");
        assert_eq!(resolved.source, ComponentSource::Config);
        assert_eq!(resolved.path, pinned);
    }

    #[test]
    fn verify_reports_a_stale_checksum() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = ComponentStore::new(dir.path());
        install_version(&store, "0.1.0");
        store.set_current("code-context", "0.1.0").expect("point");
        let mut request = request();
        request.verify = true;
        assert!(
            resolve_component(&request, &store)
                .expect("resolve")
                .verified
        );
        let binary = store
            .version_root("code-context", "0.1.0")
            .join(BIN_DIR)
            .join("cce");
        fs::write(&binary, "changed").expect("overwrite");
        let error = resolve_component(&request, &store).expect_err("integrity");
        assert!(matches!(error, ComponentError::Integrity { .. }));
    }

    #[test]
    fn a_missing_everything_request_names_the_install_command() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = ComponentStore::new(dir.path().join("components"));
        let error = resolve_component(&request(), &store).expect_err("missing");
        let text = error.to_string();
        assert!(text.contains("code-context"), "{text}");
        assert!(text.contains("fetch-components.sh"), "{text}");
    }

    #[test]
    fn configured_binaries_distinguish_pins_from_bare_names() {
        assert!(is_pinned_binary_path("/srv/bin/cce"));
        assert!(is_pinned_binary_path(r"C:\Tools\cce.exe"));
        assert!(!is_pinned_binary_path("cce"));
        assert!(!is_pinned_binary_path("  "));

        let bare = ComponentRequest::for_configured_binary("cce-id", None, "cce", false, false);
        assert_eq!(bare.id, "cce-id");
        assert!(bare.version.is_none());
        assert!(bare.path_override.is_none());
        assert_eq!(bare.fallback_binary, "cce");

        let pinned = ComponentRequest::for_configured_binary(
            " cce-id ",
            Some(" 0.1.0 "),
            " /srv/bin/cce ",
            true,
            true,
        );
        assert_eq!(pinned.id, "cce-id");
        assert_eq!(pinned.version.as_deref(), Some("0.1.0"));
        assert!(pinned.require_store);
        assert!(pinned.auto_install);
        assert_eq!(
            pinned.path_override.as_deref(),
            Some(std::path::Path::new("/srv/bin/cce"))
        );
        assert_eq!(pinned.fallback_binary, "/srv/bin/cce");
    }
}
