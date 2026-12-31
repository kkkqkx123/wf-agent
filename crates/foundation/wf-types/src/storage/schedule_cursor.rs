use serde::{Deserialize, Serialize};

/// Durable per-schedule fire cursor owned by the runtime scheduler.
///
/// One row per schedule template, keyed by template name (the entity id
/// is the name itself): `last_fire` is the unix-second cursor the
/// scheduler resumes from after a restart, so the misfire policy applies
/// to ticks missed while the process was down instead of silently
/// dropping them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScheduleCursorStorageMetadata {
    pub id: super::super::Id,
    pub schedule_name: String,
    /// Unix seconds of the last processed tick cursor.
    pub last_fire: i64,
    pub updated_at: super::super::Timestamp,
}
