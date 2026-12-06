//! Installation: fetch a release asset, verify it, lay it out, switch the
//! pointer.
//!
//! Releases follow one convention so the server and the deploy scripts can
//! agree without a manifest service: assets live on the project's release
//! page, are public, and are named
//! `<component>-<version>-<target>.tar.gz` with a sibling `.sha256` file.
//! The base host defaults to GitHub and can be pointed at a mirror.
//!
//! Installation always happens under the store lock, into a staging
//! directory, and becomes visible through a single rename. A failure at any
//! step removes the staging directory, so a version directory on disk is
//! either complete or absent.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;

use super::error::ComponentError;
use super::store::{
    io_error, sha256_file, validate_id, validate_version, ComponentStore, InstallRecord, BIN_DIR,
    RECORD_FILE,
};

/// Default release host; a mirror keeps the same path layout.
pub const DEFAULT_BASE_URL: &str = "https://github.com";
/// Bound for one artifact download.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
/// Hard cap on an artifact, so a wrong URL cannot fill the disk.
const MAX_ARTIFACT_BYTES: usize = 512 * 1024 * 1024;
/// Bound for one `--version` probe.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// How one component is published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReleaseDescriptor {
    /// Store id, also the artifact name prefix.
    pub id: &'static str,
    /// `owner/repo` hosting the release.
    pub repository: &'static str,
    /// Executable name inside the archive.
    pub binary: &'static str,
}

/// Every component this runtime knows how to provision.
pub const RELEASES: &[ReleaseDescriptor] = &[
    ReleaseDescriptor {
        id: "code-context",
        repository: "kkkqkx123/code-context-engine",
        binary: "cce",
    },
    ReleaseDescriptor {
        id: "ssh-wrapper",
        repository: "kkkqkx123/ssh-wrapper",
        binary: "ssh-wrapper",
    },
];

/// Descriptor of a known component.
pub fn release_for(id: &str) -> Option<&'static ReleaseDescriptor> {
    RELEASES.iter().find(|release| release.id == id)
}

/// Platform tag used in artifact names.
pub fn host_target() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Release asset name for one component version on this host.
pub fn artifact_name(id: &str, version: &str) -> String {
    format!("{id}-{version}-{}.tar.gz", host_target())
}

/// Download URL of one artifact. `base` is a host (and optional path prefix)
/// mirroring the GitHub release layout.
pub fn artifact_url(base: &str, release: &ReleaseDescriptor, version: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    let tag = if version.starts_with('v') {
        version.to_string()
    } else {
        format!("v{version}")
    };
    format!(
        "{base}/{}/releases/download/{tag}/{}",
        release.repository,
        artifact_name(release.id, version)
    )
}

/// Installer bound to one store and one release host.
#[derive(Debug, Clone)]
pub struct ComponentInstaller {
    store: ComponentStore,
    client: reqwest::Client,
    base_url: String,
    allow_missing_checksum: bool,
}

impl ComponentInstaller {
    /// Installer reading the release host from `WF_COMPONENT_BASE_URL`.
    pub fn from_env(store: ComponentStore) -> Self {
        let base_url = std::env::var("WF_COMPONENT_BASE_URL")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_string());
        Self::new(store).with_base_url(base_url)
    }

    /// Installer against the default release host.
    pub fn new(store: ComponentStore) -> Self {
        let client = reqwest::Client::builder()
            .timeout(DOWNLOAD_TIMEOUT)
            .build()
            .unwrap_or_default();
        Self {
            store,
            client,
            base_url: DEFAULT_BASE_URL.to_string(),
            allow_missing_checksum: false,
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        let base_url = base_url.into();
        let trimmed = base_url.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            self.base_url = trimmed.to_string();
        }
        self
    }

    /// Proceed when a release publishes no checksum file. Strict by default:
    /// an unverifiable artifact is not installed.
    pub fn allow_missing_checksum(mut self, allow: bool) -> Self {
        self.allow_missing_checksum = allow;
        self
    }

    pub fn store(&self) -> &ComponentStore {
        &self.store
    }

    /// Download, verify and install one version, then point the store at it.
    /// Installing an already installed version is a no-op that returns its
    /// record.
    pub async fn install(&self, id: &str, version: &str) -> Result<InstallRecord, ComponentError> {
        validate_id(id)?;
        validate_version(version)?;
        let release = release_for(id)
            .ok_or_else(|| ComponentError::UnknownComponent { id: id.to_string() })?;
        let _lock = self.store.lock()?;

        if self.store.version_root(id, version).is_dir() {
            return self.store.record(id, version);
        }

        let url = artifact_url(&self.base_url, release, version);
        let artifact = self.download(&url).await?;
        let expected = self.checksum(&url).await?;
        let actual = sha256_bytes(&artifact);
        match expected {
            Some(expected) if !expected.eq_ignore_ascii_case(&actual) => {
                return Err(ComponentError::Integrity {
                    id: id.to_string(),
                    version: version.to_string(),
                    expected,
                    actual,
                });
            }
            None if !self.allow_missing_checksum => {
                return Err(ComponentError::Download {
                    url: format!("{url}.sha256"),
                    detail: "the release publishes no checksum; refusing an unverifiable install"
                        .to_string(),
                });
            }
            _ => {}
        }

        self.install_archive(id, version, release, &artifact, Some(url))
    }

    /// Install from a local directory holding the executable. Used by
    /// offline deployments and tests; no network is touched.
    pub fn install_from_dir(
        &self,
        id: &str,
        version: &str,
        source: &Path,
    ) -> Result<InstallRecord, ComponentError> {
        validate_id(id)?;
        validate_version(version)?;
        let release = release_for(id)
            .ok_or_else(|| ComponentError::UnknownComponent { id: id.to_string() })?;
        let _lock = self.store.lock()?;
        if self.store.version_root(id, version).is_dir() {
            return self.store.record(id, version);
        }
        let staging = Staging::create(&self.store, id)?;
        copy_tree(source, staging.path())?;
        self.finish(id, version, release, staging, None)
    }

    /// Install from archive bytes already in memory.
    pub fn install_archive_bytes(
        &self,
        id: &str,
        version: &str,
        artifact: &[u8],
        source_url: Option<String>,
    ) -> Result<InstallRecord, ComponentError> {
        validate_id(id)?;
        validate_version(version)?;
        let release = release_for(id)
            .ok_or_else(|| ComponentError::UnknownComponent { id: id.to_string() })?;
        let _lock = self.store.lock()?;
        if self.store.version_root(id, version).is_dir() {
            return self.store.record(id, version);
        }
        self.install_archive(id, version, release, artifact, source_url)
    }

    fn install_archive(
        &self,
        id: &str,
        version: &str,
        release: &ReleaseDescriptor,
        artifact: &[u8],
        source_url: Option<String>,
    ) -> Result<InstallRecord, ComponentError> {
        let staging = Staging::create(&self.store, id)?;
        let mut archive = tar::Archive::new(GzDecoder::new(artifact));
        archive
            .unpack(staging.path())
            .map_err(|error| ComponentError::Install {
                id: id.to_string(),
                version: version.to_string(),
                detail: format!("archive could not be unpacked: {error}"),
            })?;
        self.finish(id, version, release, staging, source_url)
    }

    fn finish(
        &self,
        id: &str,
        version: &str,
        release: &ReleaseDescriptor,
        staging: Staging,
        source_url: Option<String>,
    ) -> Result<InstallRecord, ComponentError> {
        let relative = normalize_binary(staging.path(), release.binary).map_err(|detail| {
            ComponentError::Install {
                id: id.to_string(),
                version: version.to_string(),
                detail,
            }
        })?;
        let binary = staging.path().join(&relative);
        let record = InstallRecord {
            id: id.to_string(),
            version: version.to_string(),
            target: host_target(),
            binary: relative,
            sha256: sha256_file(&binary)?,
            source_url,
            installed_at: now_secs(),
        };
        let record_path = staging.path().join(RECORD_FILE);
        let body = serde_json::to_vec_pretty(&record).map_err(|error| ComponentError::Install {
            id: id.to_string(),
            version: version.to_string(),
            detail: format!("install record not serializable: {error}"),
        })?;
        fs::write(&record_path, body).map_err(|error| io_error(&record_path, error))?;

        let final_root = self.store.version_root(id, version);
        if let Some(parent) = final_root.parent() {
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        }
        let staging_path = staging.into_path();
        fs::rename(&staging_path, &final_root).map_err(|error| {
            let _ = fs::remove_dir_all(&staging_path);
            io_error(&final_root, error)
        })?;
        self.store.set_current(id, version)?;
        Ok(record)
    }

    async fn download(&self, url: &str) -> Result<Vec<u8>, ComponentError> {
        let response =
            self.client
                .get(url)
                .send()
                .await
                .map_err(|error| ComponentError::Download {
                    url: url.to_string(),
                    detail: error.to_string(),
                })?;
        let response = response
            .error_for_status()
            .map_err(|error| ComponentError::Download {
                url: url.to_string(),
                detail: error.to_string(),
            })?;
        if let Some(length) = response.content_length() {
            if length > MAX_ARTIFACT_BYTES as u64 {
                return Err(ComponentError::Download {
                    url: url.to_string(),
                    detail: format!(
                        "artifact is {length} bytes, above the {MAX_ARTIFACT_BYTES} byte cap"
                    ),
                });
            }
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|error| ComponentError::Download {
                url: url.to_string(),
                detail: error.to_string(),
            })?;
        if bytes.len() > MAX_ARTIFACT_BYTES {
            return Err(ComponentError::Download {
                url: url.to_string(),
                detail: format!(
                    "artifact is {} bytes, above the {MAX_ARTIFACT_BYTES} byte cap",
                    bytes.len()
                ),
            });
        }
        Ok(bytes.to_vec())
    }

    async fn checksum(&self, url: &str) -> Result<Option<String>, ComponentError> {
        let checksum_url = format!("{url}.sha256");
        let response = match self.client.get(&checksum_url).send().await {
            Ok(response) => response,
            Err(error) => {
                return Err(ComponentError::Download {
                    url: checksum_url,
                    detail: error.to_string(),
                });
            }
        };
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let response = response
            .error_for_status()
            .map_err(|error| ComponentError::Download {
                url: checksum_url.clone(),
                detail: error.to_string(),
            })?;
        let body = response
            .text()
            .await
            .map_err(|error| ComponentError::Download {
                url: checksum_url.clone(),
                detail: error.to_string(),
            })?;
        parse_checksum(&body)
            .map(Some)
            .ok_or_else(|| ComponentError::Download {
                url: checksum_url,
                detail: "checksum file carries no sha256 digest".to_string(),
            })
    }
}

/// Probe a binary's self-reported version through `--version`. The first
/// non-empty line is used, with a leading program name stripped, which covers
/// both bare versions and `<name> <version>` conventions.
pub async fn probe_binary_version(binary: &Path) -> Result<String, ComponentError> {
    let output = tokio::time::timeout(
        PROBE_TIMEOUT,
        tokio::process::Command::new(binary)
            .arg("--version")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| ComponentError::Install {
        id: binary.display().to_string(),
        version: "unknown".to_string(),
        detail: format!("version probe exceeded {PROBE_TIMEOUT:?}"),
    })?
    .map_err(|error| ComponentError::Install {
        id: binary.display().to_string(),
        version: "unknown".to_string(),
        detail: format!("version probe could not spawn: {error}"),
    })?;
    if !output.status.success() {
        return Err(ComponentError::Install {
            id: binary.display().to_string(),
            version: "unknown".to_string(),
            detail: format!("version probe exited with {}", output.status),
        });
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_version_output(&text).ok_or_else(|| ComponentError::Install {
        id: binary.display().to_string(),
        version: "unknown".to_string(),
        detail: "version probe printed nothing usable".to_string(),
    })
}

/// First non-empty line of a version probe, program name stripped.
pub fn parse_version_output(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let token = line
        .split_whitespace()
        .find(|token| token.chars().next().is_some_and(|ch| ch.is_ascii_digit()))
        .unwrap_or(line);
    let token = token.trim_start_matches('v');
    (!token.is_empty()).then(|| token.to_string())
}

/// Whether a probed version satisfies a configured one. Comparison ignores a
/// leading `v` and otherwise requires equality: this layer pins exact builds.
pub fn version_matches(expected: &str, actual: &str) -> bool {
    expected.trim().trim_start_matches('v') == actual.trim().trim_start_matches('v')
}

fn parse_checksum(body: &str) -> Option<String> {
    let token = body.split_whitespace().next()?;
    let valid = token.len() == 64 && token.chars().all(|ch| ch.is_ascii_hexdigit());
    valid.then(|| token.to_ascii_lowercase())
}

fn sha256_bytes(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// Move the executable to `bin/<name>` and make it executable. Archives are
/// built either with the binary already under `bin/` or flat at the root;
/// both land in the same place.
fn normalize_binary(root: &Path, name: &str) -> Result<String, String> {
    let target = root.join(BIN_DIR).join(name);
    if target.is_file() {
        make_executable(&target)?;
        return Ok(format!("{BIN_DIR}/{name}"));
    }
    let mut found = Vec::new();
    collect_named(root, name, 0, &mut found);
    match found.len() {
        0 => Err(format!(
            "archive carries no executable named '{name}' at or below {}",
            root.display()
        )),
        1 => {
            let source = &found[0];
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            fs::rename(source, &target).map_err(|error| {
                format!(
                    "executable could not be moved to {}: {error}",
                    target.display()
                )
            })?;
            make_executable(&target)?;
            Ok(format!("{BIN_DIR}/{name}"))
        }
        _ => Err(format!(
            "archive carries {} executables named '{name}'; refusing an ambiguous install",
            found.len()
        )),
    }
}

fn collect_named(dir: &Path, name: &str, depth: usize, found: &mut Vec<PathBuf>) {
    if depth > 3 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            collect_named(&path, name, depth + 1, found);
        } else if path.file_name().is_some_and(|file| file == name) {
            found.push(path);
        }
    }
}

fn make_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path)
            .map_err(|error| error.to_string())?
            .permissions()
            .mode();
        fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o755))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn copy_tree(source: &Path, target: &Path) -> Result<(), ComponentError> {
    let entries = fs::read_dir(source).map_err(|error| io_error(source, error))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let destination = target.join(entry.file_name());
        let kind = entry.file_type().map_err(|error| io_error(&path, error))?;
        if kind.is_dir() {
            fs::create_dir_all(&destination).map_err(|error| io_error(&destination, error))?;
            copy_tree(&path, &destination)?;
        } else if kind.is_file() {
            fs::copy(&path, &destination).map_err(|error| io_error(&destination, error))?;
        }
    }
    Ok(())
}

/// Staging directory that removes itself unless it is committed.
struct Staging {
    path: PathBuf,
    committed: bool,
}

impl Staging {
    fn create(store: &ComponentStore, id: &str) -> Result<Self, ComponentError> {
        let parent = store.component_root(id);
        fs::create_dir_all(&parent).map_err(|error| io_error(&parent, error))?;
        let path = parent.join(format!(
            "{}{}-{}",
            super::store::STAGING_PREFIX,
            std::process::id(),
            now_secs()
        ));
        if path.exists() {
            fs::remove_dir_all(&path).map_err(|error| io_error(&path, error))?;
        }
        fs::create_dir_all(&path).map_err(|error| io_error(&path, error))?;
        Ok(Self {
            path,
            committed: false,
        })
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn into_path(mut self) -> PathBuf {
        self.committed = true;
        std::mem::take(&mut self.path)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        for (name, body) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, name, Cursor::new(*body))
                .expect("append");
        }
        builder.into_inner().expect("finish").finish().expect("gz")
    }

    fn installer() -> (tempfile::TempDir, ComponentInstaller) {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = ComponentStore::new(dir.path().join("components"));
        (dir, ComponentInstaller::new(store))
    }

    #[test]
    fn archive_installs_the_nested_binary_and_points_the_store() {
        let (_dir, installer) = installer();
        let archive = tar_gz(&[("cce/bin/cce", b"binary"), ("cce/LICENSE", b"license text")]);
        let record = installer
            .install_archive_bytes("code-context", "0.1.0", &archive, None)
            .expect("install");
        assert_eq!(record.binary, "bin/cce");
        assert_eq!(record.version, "0.1.0");
        assert_eq!(
            installer
                .store()
                .current_version("code-context")
                .expect("read"),
            Some("0.1.0".to_string())
        );
        let executable = installer
            .store()
            .executable("code-context", "0.1.0")
            .expect("executable");
        assert_eq!(fs::read(&executable).expect("read"), b"binary");
    }

    #[test]
    fn a_flat_archive_is_normalized_into_bin() {
        let (_dir, installer) = installer();
        let archive = tar_gz(&[("cce", b"flat")]);
        let record = installer
            .install_archive_bytes("code-context", "0.1.0", &archive, None)
            .expect("install");
        assert_eq!(record.binary, "bin/cce");
    }

    #[test]
    fn an_archive_without_the_expected_binary_leaves_no_version_behind() {
        let (_dir, installer) = installer();
        let archive = tar_gz(&[("other", b"nope")]);
        let error = installer
            .install_archive_bytes("code-context", "0.1.0", &archive, None)
            .expect_err("rejected");
        assert!(matches!(error, ComponentError::Install { .. }));
        assert!(
            !installer
                .store()
                .version_root("code-context", "0.1.0")
                .exists(),
            "a failed install must not leave a version directory"
        );
    }

    #[test]
    fn installing_from_a_directory_copies_the_tree() {
        let (dir, installer) = installer();
        let source = dir.path().join("release");
        fs::create_dir_all(source.join("bin")).expect("bin");
        fs::write(source.join("bin").join("cce"), "local").expect("binary");
        let record = installer
            .install_from_dir("code-context", "0.1.0", &source)
            .expect("install");
        assert_eq!(record.source_url, None);
        assert_eq!(
            installer
                .store()
                .executable("code-context", "0.1.0")
                .expect("executable")
                .file_name()
                .and_then(|name| name.to_str()),
            Some("cce")
        );
    }

    #[test]
    fn release_urls_follow_the_github_layout() {
        let release = release_for("code-context").expect("descriptor");
        let url = artifact_url("https://github.com/", release, "0.1.0");
        assert_eq!(
            url,
            format!(
                "https://github.com/kkkqkx123/code-context-engine/releases/download/v0.1.0/{}",
                artifact_name("code-context", "0.1.0")
            )
        );
    }

    #[test]
    fn version_output_parsing_handles_bare_and_prefixed_forms() {
        assert_eq!(parse_version_output("0.5.0\n"), Some("0.5.0".to_string()));
        assert_eq!(
            parse_version_output("\nssh-wrapper 0.5.0\n"),
            Some("0.5.0".to_string())
        );
        assert_eq!(parse_version_output("v1.2.3"), Some("1.2.3".to_string()));
        assert_eq!(parse_version_output("   "), None);
        assert!(version_matches("0.5.0", "v0.5.0"));
        assert!(!version_matches("0.5.0", "0.5.1"));
    }

    #[test]
    fn checksum_files_may_carry_a_file_name() {
        let digest = "a".repeat(64);
        assert_eq!(
            parse_checksum(&format!("{digest}  artifact.tar.gz\n")),
            Some(digest.clone())
        );
        assert_eq!(parse_checksum("not-a-digest  file"), None);
    }
}
