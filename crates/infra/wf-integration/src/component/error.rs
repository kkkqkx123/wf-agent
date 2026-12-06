//! Failures of component provisioning and resolution.
//!
//! Every variant carries the fields an operator needs to act: which
//! component, which version, which directory. Text is composed here so the
//! callers can log it verbatim instead of rebuilding the same sentence in
//! three places.

use std::fmt;
use std::path::PathBuf;

/// Why a component could not be provisioned or resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComponentError {
    /// Nothing usable is installed and no fallback is allowed.
    Missing {
        id: String,
        version: Option<String>,
        root: PathBuf,
    },
    /// A configured absolute path does not point at an executable file.
    MissingBinary { path: PathBuf, detail: String },
    /// The installed version has no usable executable at the recorded path.
    BrokenBinary {
        id: String,
        version: String,
        path: PathBuf,
        detail: String,
    },
    /// The installed pointer or version directory disagrees with the request.
    VersionMismatch {
        id: String,
        requested: String,
        installed: String,
    },
    /// The install record is unreadable, incomplete or names a foreign
    /// component.
    Record {
        id: String,
        version: String,
        detail: String,
    },
    /// The binary does not match the checksum recorded at install time.
    Integrity {
        id: String,
        version: String,
        expected: String,
        actual: String,
    },
    /// Filesystem operation failed.
    Io { path: PathBuf, detail: String },
    /// A release asset could not be fetched.
    Download { url: String, detail: String },
    /// A release asset could not be unpacked or laid out.
    Install {
        id: String,
        version: String,
        detail: String,
    },
    /// Another process holds the store lock.
    Busy { root: PathBuf },
    /// The component id or version cannot be used as a path segment.
    InvalidName { kind: &'static str, value: String },
    /// The component is not described by a release descriptor.
    UnknownComponent { id: String },
}

impl ComponentError {
    /// Whether a caller may continue without this component. Missing material
    /// is recoverable by installing it; a torn or tampered install is not.
    pub fn is_missing(&self) -> bool {
        matches!(
            self,
            ComponentError::Missing { .. } | ComponentError::MissingBinary { .. }
        )
    }
}

impl fmt::Display for ComponentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ComponentError::Missing { id, version, root } => {
                let version = version
                    .as_deref()
                    .map(|value| format!(" version {value}"))
                    .unwrap_or_default();
                write!(
                    f,
                    "component '{id}'{version} is not installed under {}; install it with \
                     deploy/scripts/fetch-components.sh --component {id} --root {} (or enable \
                     automatic installation so the service fetches the release itself)",
                    root.display(),
                    root.display()
                )
            }
            ComponentError::MissingBinary { path, detail } => write!(
                f,
                "configured component binary {} is not usable: {detail}",
                path.display()
            ),
            ComponentError::BrokenBinary {
                id,
                version,
                path,
                detail,
            } => write!(
                f,
                "component '{id}' version {version} has no usable executable at {}: {detail}; \
                 reinstall that version",
                path.display()
            ),
            ComponentError::VersionMismatch {
                id,
                requested,
                installed,
            } => write!(
                f,
                "component '{id}' is installed at version {installed} but {requested} was \
                 requested; install the requested version or point component_version at the \
                 installed one"
            ),
            ComponentError::Record {
                id,
                version,
                detail,
            } => write!(
                f,
                "install record of component '{id}' version {version} is not usable: {detail}"
            ),
            ComponentError::Integrity {
                id,
                version,
                expected,
                actual,
            } => write!(
                f,
                "component '{id}' version {version} failed checksum verification (expected \
                 {expected}, got {actual}); the install is incomplete or was modified, reinstall it"
            ),
            ComponentError::Io { path, detail } => {
                write!(
                    f,
                    "component store io error at {}: {detail}",
                    path.display()
                )
            }
            ComponentError::Download { url, detail } => {
                write!(f, "component download from {url} failed: {detail}")
            }
            ComponentError::Install {
                id,
                version,
                detail,
            } => {
                write!(
                    f,
                    "component '{id}' version {version} could not be installed: {detail}"
                )
            }
            ComponentError::Busy { root } => write!(
                f,
                "another component install holds the lock at {}; wait for it to finish or remove \
                 the lock file if the installer died",
                root.join(super::store::LOCK_FILE).display()
            ),
            ComponentError::InvalidName { kind, value } => {
                write!(f, "component {kind} '{value}' is not a safe path segment")
            }
            ComponentError::UnknownComponent { id } => write!(
                f,
                "component '{id}' has no release descriptor; known components are \
                 code-context and ssh-wrapper"
            ),
        }
    }
}

impl std::error::Error for ComponentError {}
