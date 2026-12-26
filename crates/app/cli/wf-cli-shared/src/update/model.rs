//! Version and platform model for the self-updater.

use std::fmt;

use crate::update::UpdateError;

/// Version compiled into this CLI binary.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Placeholder package host used when neither `--base-url` nor
/// `WF_PACKAGE_BASE_URL` is provided.
pub const DEFAULT_PACKAGE_BASE_URL: &str = "https://packages.example.com/wf-agent";

/// Environment variable overriding the package base URL.
pub const PACKAGE_BASE_URL_ENV: &str = "WF_PACKAGE_BASE_URL";

/// Three-component numeric version used for updater comparisons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    /// Parse `MAJOR.MINOR.PATCH` with an optional leading `v`.
    pub fn parse(raw: &str) -> Result<Self, UpdateError> {
        let trimmed = raw.trim();
        let stripped = trimmed.strip_prefix('v').unwrap_or(trimmed);
        let mut parts = stripped.split('.');
        let major = parse_component(parts.next(), raw)?;
        let minor = parse_component(parts.next(), raw)?;
        let patch = parse_component(parts.next(), raw)?;
        if parts.next().is_some() {
            return Err(UpdateError::InvalidVersion(format!(
                "expected MAJOR.MINOR.PATCH, got '{raw}'"
            )));
        }
        Ok(Self {
            major,
            minor,
            patch,
        })
    }
}

fn parse_component(part: Option<&str>, raw: &str) -> Result<u64, UpdateError> {
    let part = part.ok_or_else(|| {
        UpdateError::InvalidVersion(format!("expected MAJOR.MINOR.PATCH, got '{raw}'"))
    })?;
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(UpdateError::InvalidVersion(format!(
            "invalid numeric version component '{part}' in '{raw}'"
        )));
    }
    part.parse::<u64>().map_err(|_| {
        UpdateError::InvalidVersion(format!("version component out of range in '{raw}'"))
    })
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Platform tag used in release asset names (`linux-x86_64`, etc.).
pub fn current_platform() -> Result<String, UpdateError> {
    let os = if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        return Err(UpdateError::UnsupportedPlatform(
            "unsupported operating system for self-update".to_string(),
        ));
    };
    let arch = if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        return Err(UpdateError::UnsupportedPlatform(
            "unsupported CPU architecture for self-update".to_string(),
        ));
    };
    Ok(format!("{os}-{arch}"))
}

/// Release asset name for the CLI package.
pub fn package_filename(version: &Version, platform: &str) -> String {
    format!("wf-agent-cli-{version}-{platform}.tar.gz")
}

/// Checksum sibling name for a release asset.
pub fn checksum_filename(asset: &str) -> String {
    format!("{asset}.sha256")
}

/// Join the package base URL with a release asset name.
pub fn release_url(base_url: &str, file_name: &str) -> String {
    format!("{}/{}", base_url.trim_end_matches('/'), file_name)
}

/// Outcome of comparing the running version with a requested target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateDecision {
    UpToDate {
        current: Version,
        target: Version,
    },
    Available {
        current: Version,
        target: Version,
        asset: String,
    },
    DowngradeRefused {
        current: Version,
        target: Version,
    },
}

impl UpdateDecision {
    /// Compare the running version against a requested target version.
    pub fn evaluate(target_raw: &str, platform: &str) -> Result<Self, UpdateError> {
        let current = Version::parse(CURRENT_VERSION)?;
        let target = Version::parse(target_raw)?;
        if target > current {
            Ok(Self::Available {
                current,
                target,
                asset: package_filename(&target, platform),
            })
        } else if target < current {
            Ok(Self::DowngradeRefused { current, target })
        } else {
            Ok(Self::UpToDate { current, target })
        }
    }
}
