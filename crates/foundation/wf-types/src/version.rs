//! Business versioning shared by every definition kind.
//!
//! The version field of a definition is a strict MAJOR.MINOR.PATCH label
//! used only as a business tag; it never affects checkpoint format or
//! storage schema versions. Anything that is not exactly three numeric
//! segments is rejected instead of coerced, so malformed input can never
//! slip through as a different version.

use serde::{Deserialize, Serialize};

/// Semantic version increment strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionStrategy {
    Patch,
    Minor,
    Major,
}

/// Parse a strict MAJOR.MINOR.PATCH business version.
pub fn parse_business_version(version: &str) -> Result<(u32, u32, u32), String> {
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() != 3 {
        return Err(format!(
            "invalid business version: '{version}', expected MAJOR.MINOR.PATCH"
        ));
    }
    let mut numbers = [0u32; 3];
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() || (part.len() > 1 && part.starts_with('0')) {
            return Err(format!(
                "invalid business version: '{version}', expected MAJOR.MINOR.PATCH"
            ));
        }
        numbers[index] = part.parse::<u32>().map_err(|_| {
            format!("invalid business version: '{version}', expected MAJOR.MINOR.PATCH")
        })?;
    }
    Ok((numbers[0], numbers[1], numbers[2]))
}

/// Serialization predicate for definition revisions: revision zero is the
/// unsaved state and stays off the wire so a freshly built definition
/// carries no revision claim.
pub fn revision_is_zero(revision: &u64) -> bool {
    *revision == 0
}

/// Validate an optional business version: absent is always valid, present
/// must parse strictly.
pub fn validate_business_version(version: Option<&str>) -> Result<(), String> {
    match version {
        None => Ok(()),
        Some(value) => parse_business_version(value).map(|_| ()),
    }
}

/// Auto-increment a strict semver string by the given strategy.
pub fn auto_increment_version(
    current_version: &str,
    strategy: VersionStrategy,
) -> Result<String, String> {
    let (major, minor, patch) = parse_business_version(current_version)?;
    let bump = |value: u32| -> Result<u32, String> {
        value.checked_add(1).ok_or_else(|| {
            format!("business version '{current_version}' cannot be incremented further")
        })
    };
    let (major, minor, patch) = match strategy {
        VersionStrategy::Major => (bump(major)?, 0, 0),
        VersionStrategy::Minor => (major, bump(minor)?, 0),
        VersionStrategy::Patch => (major, minor, bump(patch)?),
    };
    Ok(format!("{major}.{minor}.{patch}"))
}

/// Whether a saved snapshot is a deliberate release or an automatic
/// preservation of the prior formal state taken before a mutation.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotKind {
    /// Saved deliberately through a manual release snapshot operation.
    #[default]
    Release,
    /// Saved automatically to preserve the prior state before a mutation.
    Automatic,
}

impl SnapshotKind {
    /// Stable storage and wire name of the snapshot kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Automatic => "automatic",
        }
    }

    /// Parse a stored snapshot kind name; unknown names yield `None` so
    /// callers can fall back to label-based inference.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "release" => Some(Self::Release),
            "automatic" => Some(Self::Automatic),
            _ => None,
        }
    }
}

/// One saved snapshot of a formal definition, described without loading its
/// full content. The label is the snapshot identity callers pass back to
/// the single-version read, rollback and delete operations.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VersionSummary {
    /// Snapshot label: a business version for release snapshots, or a
    /// system label (for example a pre-update preservation stamp) for
    /// automatically saved prior states.
    pub label: String,
    /// Snapshot creation time in milliseconds since the Unix epoch, as
    /// recorded by the storage layer when the snapshot was written.
    pub snapshot_created_at: i64,
    /// SHA-256 hex digest of the stored snapshot bytes.
    pub content_hash: Option<String>,
    /// Definition name at snapshot time.
    pub name: String,
    /// Definition author at snapshot time, when the kind carries one.
    pub author: String,
    /// Whether this snapshot is a deliberate release or an automatic
    /// preservation of the prior formal state.
    #[serde(default)]
    pub snapshot_kind: SnapshotKind,
    /// Why the snapshot was taken: a manual release, or the trigger
    /// point that preserved the prior state before a mutation.
    #[serde(default)]
    pub reason: String,
    /// Whether this snapshot's label equals the formal definition's own
    /// business version right now. Filled by the application layer;
    /// the storage layer always reports `false`.
    #[serde(default)]
    pub is_current: bool,
}

/// Retention policy for snapshot pruning of one definition.
///
/// Every field is optional and defaults conservatively: release
/// snapshots are unlimited unless a keep count is stated, automatic
/// snapshots keep the newest 50 unless stated otherwise, and the
/// automatic age cap is off unless stated. Protected snapshots (the
/// current formal version, pinned references, the newest of each
/// kind) survive every policy.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub struct SnapshotPrunePolicy {
    /// Release snapshots to keep (newest first); absent means unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_keep: Option<usize>,
    /// Automatic snapshots to keep (newest first); absent means 50.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automatic_keep: Option<usize>,
    /// Maximum automatic snapshot age in milliseconds; absent means no
    /// age limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automatic_max_age_ms: Option<i64>,
}

impl SnapshotPrunePolicy {
    /// Effective automatic keep count under the conservative default.
    pub fn automatic_keep_limit(&self) -> usize {
        self.automatic_keep.unwrap_or(50)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_parse_accepts_three_numeric_segments() {
        assert_eq!(parse_business_version("1.2.3"), Ok((1, 2, 3)));
        assert_eq!(parse_business_version("0.0.0"), Ok((0, 0, 0)));
    }

    #[test]
    fn strict_parse_rejects_coercible_shapes() {
        for bad in [
            "", "v2", "1.2", "1.2.3.4", "1..3", "1.2.x", "-1.0.0", "1.2.3 ", "01.2.3", "1.02.3",
            "1.2.03",
        ] {
            assert!(parse_business_version(bad).is_err(), "{bad:?}");
        }
        assert!(validate_business_version(None).is_ok());
        assert!(validate_business_version(Some("not-a-version")).is_err());
    }

    #[test]
    fn revision_zero_is_the_unsaved_state() {
        assert!(revision_is_zero(&0));
        assert!(!revision_is_zero(&1));
    }

    #[test]
    fn increment_resets_lower_segments() {
        assert_eq!(
            auto_increment_version("1.2.3", VersionStrategy::Patch).unwrap(),
            "1.2.4"
        );
        assert_eq!(
            auto_increment_version("1.2.3", VersionStrategy::Minor).unwrap(),
            "1.3.0"
        );
        assert_eq!(
            auto_increment_version("1.2.3", VersionStrategy::Major).unwrap(),
            "2.0.0"
        );
        assert!(auto_increment_version("4294967295.0.0", VersionStrategy::Major).is_err());
    }
}
