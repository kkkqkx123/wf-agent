use crate::error::CheckpointError;
use std::cmp::Ordering;
use std::fmt;

pub const CURRENT_FORMAT_VERSION: &str = "1";
pub const MIN_COMPATIBLE_VERSION: &str = "1";

/// Format version parsed into a numeric value so that comparison uses
/// integer ordering instead of string ordering.
///
/// The development phase locks the checkpoint format to a single version:
/// rows at any other version are rejected, never migrated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatVersion {
    pub value: u32,
}

impl FormatVersion {
    pub fn parse(version: &str) -> Result<Self, CheckpointError> {
        let value = version
            .trim()
            .parse::<u32>()
            .map_err(|_| invalid_version(version))?;
        Ok(Self { value })
    }
}

fn invalid_version(version: &str) -> CheckpointError {
    CheckpointError::Validation {
        reason: format!("invalid format version: '{version}'"),
    }
}

impl fmt::Display for FormatVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.value)
    }
}

impl PartialOrd for FormatVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FormatVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.value.cmp(&other.value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionCompatibility {
    pub compatible: bool,
    pub requires_migration: bool,
    pub reason: String,
}

/// The single supported checkpoint format version and its compatibility
/// rules. There is exactly one current version and it is also the minimum
/// compatible one, so compatibility is an equality check.
pub struct VersionManager {
    current_version: String,
    current_format: FormatVersion,
    min_compatible: String,
    min_compatible_format: FormatVersion,
}

impl VersionManager {
    pub fn new() -> Self {
        Self {
            current_version: CURRENT_FORMAT_VERSION.to_string(),
            current_format: FormatVersion::parse(CURRENT_FORMAT_VERSION)
                .expect("CURRENT_FORMAT_VERSION must be a valid format version"),
            min_compatible: MIN_COMPATIBLE_VERSION.to_string(),
            min_compatible_format: FormatVersion::parse(MIN_COMPATIBLE_VERSION)
                .expect("MIN_COMPATIBLE_VERSION must be a valid format version"),
        }
    }

    pub fn check_compatibility(&self, data_version: &str) -> VersionCompatibility {
        let version = match FormatVersion::parse(data_version) {
            Ok(v) => v,
            Err(e) => {
                return VersionCompatibility {
                    compatible: false,
                    requires_migration: false,
                    reason: format!("{e}"),
                }
            }
        };

        if version < self.min_compatible_format {
            return VersionCompatibility {
                compatible: false,
                requires_migration: false,
                reason: format!(
                    "checkpoint version {version} is older than the minimum compatible version {}",
                    self.min_compatible
                ),
            };
        }

        if version > self.current_format {
            return VersionCompatibility {
                compatible: false,
                requires_migration: false,
                reason: format!(
                    "checkpoint version {version} is newer than the current version {}",
                    self.current_version
                ),
            };
        }

        VersionCompatibility {
            compatible: true,
            requires_migration: false,
            reason: "direct compatible".to_string(),
        }
    }

    pub fn ensure_compatible(&self, data_version: &str) -> Result<(), CheckpointError> {
        let compatibility = self.check_compatibility(data_version);
        if !compatibility.compatible {
            return Err(CheckpointError::VersionIncompatible {
                current: self.current_version.to_string(),
                required: data_version.to_string(),
            });
        }
        Ok(())
    }

    pub fn current_version(&self) -> &str {
        &self.current_version
    }

    pub fn min_compatible_version(&self) -> &str {
        &self.min_compatible
    }

    pub fn validate_version_metadata(
        &self,
        metadata: Option<&serde_json::Map<String, serde_json::Value>>,
    ) -> Result<(), CheckpointError> {
        let Some(version) = metadata
            .and_then(|m| m.get("customFields"))
            .and_then(|c| c.as_object())
            .and_then(|c| c.get("formatVersion"))
            .and_then(|v| v.as_str())
        else {
            return Err(CheckpointError::Validation {
                reason: "checkpoint metadata missing customFields.formatVersion".to_string(),
            });
        };
        self.ensure_compatible(version)
    }

    pub fn add_version_metadata(
        &self,
        metadata: &mut serde_json::Map<String, serde_json::Value>,
        now_ms: i64,
    ) {
        let custom = metadata
            .entry("customFields".to_string())
            .or_insert_with(|| serde_json::Value::Object(Default::default()));
        if let Some(custom) = custom.as_object_mut() {
            custom.insert(
                "formatVersion".to_string(),
                serde_json::json!(self.current_version()),
            );
            custom.insert("createdAt".to_string(), serde_json::json!(now_ms));
        }
    }

    pub fn get_version_distance(&self, a: &str, b: &str) -> Result<i64, CheckpointError> {
        let a = FormatVersion::parse(a)?;
        let b = FormatVersion::parse(b)?;
        Ok(a.value as i64 - b.value as i64)
    }

    pub fn compare(&self, a: &str, b: &str) -> Result<Ordering, CheckpointError> {
        Ok(FormatVersion::parse(a)?.cmp(&FormatVersion::parse(b)?))
    }
}

impl Default for VersionManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_version_locked() {
        let vm = VersionManager::new();
        assert_eq!(vm.current_version(), "1");
        assert_eq!(vm.min_compatible_version(), "1");
    }

    #[test]
    fn compatibility_at_current() {
        let c = VersionManager::new().check_compatibility("1");
        assert!(c.compatible);
        assert!(!c.requires_migration);
    }

    #[test]
    fn compatibility_rejects_other_versions() {
        let vm = VersionManager::new();
        assert!(!vm.check_compatibility("2").compatible);
        assert!(!vm.check_compatibility("0").compatible);
        assert!(!vm.check_compatibility("not-a-version").compatible);
    }
}
