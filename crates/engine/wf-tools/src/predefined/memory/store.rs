//! Shared in-memory stores for the memory tools.
//!
//! Session notes (record_note / recall_notes / list_categories) are scoped
//! per execution. Long-term memory (memory_remember / memory_forget /
//! memory_list) is shared across executions and lives behind the installable
//! [`super::backend::MemoryBackend`], so it can survive a restart when the host
//! gives it a location.

use std::sync::Arc;

use dashmap::DashMap;

use super::backend::{memory_backend, MemoryBackend};

#[derive(Debug, Clone)]
pub(crate) struct SessionNote {
    pub(crate) note: String,
    pub(crate) category: Option<String>,
    pub(crate) timestamp: i64,
}

pub(crate) type NoteMap = DashMap<String, Vec<SessionNote>>;

/// Shared state across the memory tools: per-execution session notes plus the
/// handle long-term memory goes through.
pub(crate) struct MemoryStore {
    pub(crate) notes: NoteMap,
}

impl MemoryStore {
    pub(crate) fn new() -> Self {
        Self {
            notes: DashMap::new(),
        }
    }

    /// Backend the long-term memory tools call. Resolved per call so a backend
    /// installed after the registry was built still takes effect.
    pub(crate) fn memory(&self) -> Arc<dyn MemoryBackend> {
        memory_backend()
    }
}
