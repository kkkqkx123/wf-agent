//! In-memory tests for the self-updater state machine.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};

use super::fs::UpdateFs;
use super::model::{checksum_filename, package_filename, UpdateDecision, Version, CURRENT_VERSION};
use super::transport::ReleaseTransport;
use super::{
    apply, backup_path, load_state, new_path, parse_checksum_file, rollback, state_path, status,
    ApplyOptions, UpdateError,
};

const BASE_URL: &str = "https://packages.test/wf-agent";
const PLATFORM: &str = "linux-x86_64";
const TARGET: &str = "9.9.9";

struct MemoryFs {
    files: RefCell<BTreeMap<PathBuf, Vec<u8>>>,
    dirs: RefCell<BTreeSet<PathBuf>>,
    executable: RefCell<BTreeSet<PathBuf>>,
    exe: PathBuf,
    temp: PathBuf,
    fail_rename_to: RefCell<Option<PathBuf>>,
}

impl MemoryFs {
    fn new(exe: &str, initial: &[u8]) -> Self {
        let exe = PathBuf::from(exe);
        let mut files = BTreeMap::new();
        files.insert(exe.clone(), initial.to_vec());
        Self {
            files: RefCell::new(files),
            dirs: RefCell::new(BTreeSet::new()),
            executable: RefCell::new(BTreeSet::new()),
            exe,
            temp: PathBuf::from("/tmp"),
            fail_rename_to: RefCell::new(None),
        }
    }

    fn file(&self, path: &Path) -> Option<Vec<u8>> {
        self.files.borrow().get(path).cloned()
    }

    fn has_file(&self, path: &Path) -> bool {
        self.files.borrow().contains_key(path)
    }

    fn file_count(&self) -> usize {
        self.files.borrow().len()
    }
}

impl UpdateFs for MemoryFs {
    fn current_exe(&self) -> Result<PathBuf, UpdateError> {
        Ok(self.exe.clone())
    }

    fn read_to_string(&self, path: &Path) -> Result<String, UpdateError> {
        let bytes = self.file(path).ok_or_else(|| {
            UpdateError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("missing file {}", path.display()),
            ))
        })?;
        String::from_utf8(bytes).map_err(|err| {
            UpdateError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, err))
        })
    }

    fn read_bytes(&self, path: &Path) -> Result<Vec<u8>, UpdateError> {
        self.file(path).ok_or_else(|| {
            UpdateError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("missing file {}", path.display()),
            ))
        })
    }

    fn write_bytes(&self, path: &Path, bytes: &[u8]) -> Result<(), UpdateError> {
        self.files
            .borrow_mut()
            .insert(path.to_path_buf(), bytes.to_vec());
        Ok(())
    }

    fn create_dir_all(&self, path: &Path) -> Result<(), UpdateError> {
        let mut dirs = self.dirs.borrow_mut();
        for ancestor in path.ancestors() {
            if ancestor.as_os_str().is_empty() {
                break;
            }
            dirs.insert(ancestor.to_path_buf());
        }
        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<(), UpdateError> {
        if self.fail_rename_to.borrow().as_deref() == Some(to) {
            return Err(UpdateError::Io(std::io::Error::other(
                "injected rename failure",
            )));
        }
        let bytes = self.file(from).ok_or_else(|| {
            UpdateError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("missing file {}", from.display()),
            ))
        })?;
        self.files.borrow_mut().remove(from);
        self.files.borrow_mut().insert(to.to_path_buf(), bytes);
        Ok(())
    }

    fn copy(&self, from: &Path, to: &Path) -> Result<(), UpdateError> {
        let bytes = self.file(from).ok_or_else(|| {
            UpdateError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("missing file {}", from.display()),
            ))
        })?;
        self.files.borrow_mut().insert(to.to_path_buf(), bytes);
        Ok(())
    }

    fn remove_file(&self, path: &Path) -> Result<(), UpdateError> {
        self.files.borrow_mut().remove(path);
        self.executable.borrow_mut().remove(path);
        Ok(())
    }

    fn remove_dir_all(&self, path: &Path) -> Result<(), UpdateError> {
        let mut files = self.files.borrow_mut();
        files.retain(|key, _| !key.starts_with(path));
        let mut dirs = self.dirs.borrow_mut();
        dirs.retain(|key| !key.starts_with(path));
        Ok(())
    }

    fn exists(&self, path: &Path) -> Result<bool, UpdateError> {
        Ok(self.files.borrow().contains_key(path) || self.dirs.borrow().contains(path))
    }

    fn set_executable(&self, path: &Path) -> Result<(), UpdateError> {
        self.executable.borrow_mut().insert(path.to_path_buf());
        Ok(())
    }

    fn temp_dir(&self) -> Result<PathBuf, UpdateError> {
        Ok(self.temp.clone())
    }
}

struct StubTransport {
    responses: BTreeMap<String, Vec<u8>>,
}

impl StubTransport {
    fn new() -> Self {
        Self {
            responses: BTreeMap::new(),
        }
    }

    fn with_asset(mut self, version: &str, archive: Vec<u8>, checksum: Option<String>) -> Self {
        let asset = package_filename(&Version::parse(version).expect("version"), PLATFORM);
        let asset_url = super::release_url(BASE_URL, &asset);
        self.responses.insert(asset_url, archive.clone());
        if let Some(checksum) = checksum {
            let checksum_url = super::release_url(BASE_URL, &checksum_filename(&asset));
            self.responses.insert(checksum_url, checksum.into_bytes());
        }
        self
    }
}

impl ReleaseTransport for StubTransport {
    async fn fetch_text(&self, url: &str) -> Result<String, UpdateError> {
        match self.responses.get(url) {
            Some(bytes) => String::from_utf8(bytes.clone())
                .map_err(|err| UpdateError::Transport(err.to_string())),
            None => Err(UpdateError::NotFound(url.to_string())),
        }
    }

    async fn fetch_bytes(&self, url: &str) -> Result<Vec<u8>, UpdateError> {
        self.responses
            .get(url)
            .cloned()
            .ok_or_else(|| UpdateError::NotFound(url.to_string()))
    }
}

fn make_tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for (path, data) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        let mut reader: &[u8] = data;
        builder
            .append_data(&mut header, path, &mut reader)
            .expect("append tar entry");
    }
    let encoder = builder.into_inner().expect("finish tar stream");
    encoder.finish().expect("finish gzip stream")
}

fn cli_archive(version: &str) -> Vec<u8> {
    let dir = format!("wf-agent-cli-{version}-{PLATFORM}");
    let bin_path = format!("{dir}/wf");
    let headless_path = format!("{dir}/wf-headless");
    make_tar_gz(&[
        (bin_path.as_str(), b"new-binary"),
        (headless_path.as_str(), b"headless-binary"),
    ])
}

fn checksum_for(archive: &[u8]) -> String {
    let digest = Sha256::digest(archive);
    let hex = hex::encode(digest);
    let asset = package_filename(&Version::parse(TARGET).expect("version"), PLATFORM);
    format!("{hex}  {asset}\n")
}

fn options(allow_missing_checksum: bool) -> ApplyOptions {
    ApplyOptions {
        base_url: BASE_URL.to_string(),
        target_version: TARGET.to_string(),
        platform: PLATFORM.to_string(),
        allow_missing_checksum,
    }
}

const EXE: &str = "/opt/wf/bin/wf";

#[test]
fn version_parsing_and_decisions() {
    let version = Version::parse("v1.2.3").expect("parse");
    assert_eq!(version.to_string(), "1.2.3");
    assert!(Version::parse("1.2").is_err());
    assert!(Version::parse("1.2.x").is_err());
    assert!(Version::parse("1.2.3.4").is_err());

    let available = UpdateDecision::evaluate(TARGET, PLATFORM).expect("evaluate available target");
    match available {
        UpdateDecision::Available { asset, .. } => {
            assert_eq!(asset, "wf-agent-cli-9.9.9-linux-x86_64.tar.gz");
        }
        other => panic!("expected available, got {other:?}"),
    }

    let up_to_date = UpdateDecision::evaluate(CURRENT_VERSION, PLATFORM).expect("evaluate current");
    assert!(matches!(up_to_date, UpdateDecision::UpToDate { .. }));

    let downgrade = UpdateDecision::evaluate("0.0.1", PLATFORM).expect("evaluate downgrade");
    assert!(matches!(downgrade, UpdateDecision::DowngradeRefused { .. }));
}

#[test]
fn checksum_file_parsing() {
    let hex = "a".repeat(64);
    let parsed = parse_checksum_file(&format!("{hex}  file.tar.gz\n")).expect("parse checksum");
    assert_eq!(parsed, hex);
    assert!(parse_checksum_file("").is_err());
    assert!(parse_checksum_file("not-a-digest file.tar.gz").is_err());
    assert!(parse_checksum_file(&format!("{}  file.tar.gz", "z".repeat(64))).is_err());
}

#[tokio::test]
async fn apply_happy_path_status_and_rollback() {
    let fs = MemoryFs::new(EXE, b"old-binary");
    let archive = cli_archive(TARGET);
    let transport =
        StubTransport::new().with_asset(TARGET, archive.clone(), Some(checksum_for(&archive)));

    let outcome = apply(&fs, &transport, &options(false))
        .await
        .expect("apply succeeds");
    assert!(outcome.checksum_verified);
    assert_eq!(outcome.version.to_string(), TARGET);
    assert_eq!(outcome.previous_version.to_string(), CURRENT_VERSION);
    assert_eq!(fs.file(Path::new(EXE)).as_deref(), Some(&b"new-binary"[..]));
    assert_eq!(
        fs.file(&backup_path(Path::new(EXE))).as_deref(),
        Some(&b"old-binary"[..])
    );
    assert!(!fs.has_file(&new_path(Path::new(EXE))));
    let state = load_state(&fs, Path::new(EXE))
        .expect("load state")
        .expect("state present");
    assert_eq!(state.version, TARGET);
    assert_eq!(state.previous_version, CURRENT_VERSION);
    assert!(state.checksum_verified);
    // Only the binary, backup, and state record remain after staging cleanup.
    assert_eq!(fs.file_count(), 3);

    let report = status(&fs).expect("status");
    assert_eq!(report.current_version.to_string(), CURRENT_VERSION);
    assert!(report.backup_exists);
    assert_eq!(
        report.last_update.as_ref().map(|v| v.version.as_str()),
        Some(TARGET)
    );

    let rolled = rollback(&fs).expect("rollback");
    assert_eq!(rolled.previous_version.as_deref(), Some(CURRENT_VERSION));
    assert_eq!(fs.file(Path::new(EXE)).as_deref(), Some(&b"old-binary"[..]));
    assert!(!fs.has_file(&backup_path(Path::new(EXE))));
    assert!(!fs.has_file(&state_path(Path::new(EXE))));
    assert!(matches!(rollback(&fs), Err(UpdateError::NoBackup(_))));
}

#[tokio::test]
async fn checksum_mismatch_leaves_binary_untouched() {
    let fs = MemoryFs::new(EXE, b"old-binary");
    let archive = cli_archive(TARGET);
    let bad_checksum = format!("{}  asset\n", "0".repeat(64));
    let transport = StubTransport::new().with_asset(TARGET, archive, Some(bad_checksum));

    let err = apply(&fs, &transport, &options(false))
        .await
        .expect_err("checksum mismatch must fail");
    assert!(matches!(err, UpdateError::ChecksumMismatch { .. }));
    assert_eq!(fs.file(Path::new(EXE)).as_deref(), Some(&b"old-binary"[..]));
    assert_eq!(fs.file_count(), 1);
}

#[tokio::test]
async fn missing_checksum_requires_opt_in() {
    let fs = MemoryFs::new(EXE, b"old-binary");
    let archive = cli_archive(TARGET);
    let transport = StubTransport::new().with_asset(TARGET, archive, None);

    let err = apply(&fs, &transport, &options(false))
        .await
        .expect_err("missing checksum must fail by default");
    assert!(matches!(err, UpdateError::ChecksumMissing(_)));
    assert_eq!(fs.file(Path::new(EXE)).as_deref(), Some(&b"old-binary"[..]));

    let outcome = apply(&fs, &transport, &options(true))
        .await
        .expect("opt-in allows missing checksum");
    assert!(!outcome.checksum_verified);
    assert_eq!(fs.file(Path::new(EXE)).as_deref(), Some(&b"new-binary"[..]));
}

#[tokio::test]
async fn transport_failure_leaves_no_artifacts() {
    let fs = MemoryFs::new(EXE, b"old-binary");
    let transport = StubTransport::new();
    let err = apply(&fs, &transport, &options(false))
        .await
        .expect_err("missing asset must fail");
    assert!(matches!(err, UpdateError::NotFound(_)));
    assert_eq!(fs.file(Path::new(EXE)).as_deref(), Some(&b"old-binary"[..]));
    assert_eq!(fs.file_count(), 1);
}

#[tokio::test]
async fn rename_failure_cleans_up_staging_and_backup() {
    let fs = MemoryFs::new(EXE, b"old-binary");
    *fs.fail_rename_to.borrow_mut() = Some(PathBuf::from(EXE));
    let archive = cli_archive(TARGET);
    let transport =
        StubTransport::new().with_asset(TARGET, archive.clone(), Some(checksum_for(&archive)));

    let err = apply(&fs, &transport, &options(false))
        .await
        .expect_err("rename failure must surface");
    assert!(matches!(err, UpdateError::Io(_)));
    assert_eq!(fs.file(Path::new(EXE)).as_deref(), Some(&b"old-binary"[..]));
    assert_eq!(fs.file_count(), 1);
}

#[tokio::test]
async fn archive_without_binary_is_rejected() {
    let fs = MemoryFs::new(EXE, b"old-binary");
    let archive = make_tar_gz(&[("pkg/README.md", b"docs")]);
    let transport =
        StubTransport::new().with_asset(TARGET, archive.clone(), Some(checksum_for(&archive)));

    let err = apply(&fs, &transport, &options(false))
        .await
        .expect_err("archive without wf must fail");
    assert!(matches!(err, UpdateError::MissingExecutable(_)));
    assert_eq!(fs.file(Path::new(EXE)).as_deref(), Some(&b"old-binary"[..]));
    assert_eq!(fs.file_count(), 1);
}

#[tokio::test]
async fn downgrade_is_refused() {
    let fs = MemoryFs::new(EXE, b"old-binary");
    let transport = StubTransport::new();
    let mut opts = options(false);
    opts.target_version = "0.0.1".to_string();
    let err = apply(&fs, &transport, &opts)
        .await
        .expect_err("downgrade must be refused");
    assert!(matches!(err, UpdateError::InvalidState(_)));
}
