//! Per-execution driver sessions.
//!
//! The driver keeps one cursor, one recording state and one set of foreground
//! claims per session, and it reclaims an idle session after five minutes. Two
//! concurrent executions sharing the implicit transport session would therefore
//! steal each other's pointer, so every execution gets a named session and the
//! adapter - never the model - puts that name on each call.
//!
//! The book is also where staleness is decided: a session older than the
//! configured renewal point is probed before reuse instead of being discovered
//! dead in the middle of a click.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Prefix that keeps generated session names recognizable in driver logs.
pub const SESSION_PREFIX: &str = "wf-";

/// Session name for one execution.
pub fn session_name(execution_id: &str) -> String {
    format!("{SESSION_PREFIX}{execution_id}")
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    started: Instant,
    last_used: Instant,
    active: bool,
}

/// Which executions currently hold a driver session, and since when.
///
/// Pure bookkeeping: no I/O, so it is safe to consult from a handler without
/// holding a runtime lock across an await.
pub struct SessionBook {
    entries: Mutex<HashMap<String, Entry>>,
    renewal_after: Duration,
}

impl SessionBook {
    pub fn new(renewal_after: Duration) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            renewal_after,
        }
    }

    /// Whether a live session is already known for this name.
    pub fn is_active(&self, name: &str) -> bool {
        let mut entries = wf_common::lock::lock_ok(self.entries.lock());
        match entries.get_mut(name) {
            Some(entry) if entry.active => {
                entry.last_used = Instant::now();
                true
            }
            _ => false,
        }
    }

    /// Record that a session was created or confirmed. Restarting the clock
    /// here is what makes the renewal threshold meaningful.
    pub fn mark_active(&self, name: &str) {
        let now = Instant::now();
        let mut entries = wf_common::lock::lock_ok(self.entries.lock());
        entries.insert(
            name.to_string(),
            Entry {
                started: now,
                last_used: now,
                active: true,
            },
        );
    }

    /// Record that the driver no longer knows this session, so the next call
    /// creates it again instead of failing the same way.
    pub fn mark_lost(&self, name: &str) {
        let mut entries = wf_common::lock::lock_ok(self.entries.lock());
        entries.remove(name);
    }

    /// Whether the session has been alive long enough that a probe is cheaper
    /// than a failed action.
    pub fn needs_probe(&self, name: &str) -> bool {
        let entries = wf_common::lock::lock_ok(self.entries.lock());
        match entries.get(name) {
            Some(entry) if entry.active => entry.started.elapsed() >= self.renewal_after,
            _ => false,
        }
    }

    /// Drop bookkeeping for sessions the driver has already reclaimed. Keeps
    /// a long-lived process from accumulating one entry per execution.
    pub fn forget_idle(&self, ttl: Duration) {
        let mut entries = wf_common::lock::lock_ok(self.entries.lock());
        entries.retain(|_, entry| entry.last_used.elapsed() < ttl);
    }

    /// Best-effort count of sessions the adapter still treats as live.
    pub fn active_count(&self) -> usize {
        let entries = wf_common::lock::lock_ok(self.entries.lock());
        entries.values().filter(|entry| entry.active).count()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        wf_common::lock::lock_ok(self.entries.lock()).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_prefixed_and_unique_per_execution() {
        assert_eq!(session_name("abc"), "wf-abc");
        assert_ne!(session_name("abc"), session_name("abd"));
    }

    #[test]
    fn a_fresh_book_reports_nothing_active() {
        let book = SessionBook::new(Duration::from_secs(60));
        assert!(!book.is_active("wf-a"));
        assert!(!book.needs_probe("wf-a"));
    }

    #[test]
    fn marking_active_makes_it_reusable() {
        let book = SessionBook::new(Duration::from_secs(60));
        book.mark_active("wf-a");
        assert!(book.is_active("wf-a"));
        assert!(!book.needs_probe("wf-a"));
    }

    #[test]
    fn an_old_session_is_probed_before_reuse() {
        let book = SessionBook::new(Duration::ZERO);
        book.mark_active("wf-a");
        assert!(book.needs_probe("wf-a"));
    }

    #[test]
    fn a_lost_session_is_forgotten() {
        let book = SessionBook::new(Duration::from_secs(60));
        book.mark_active("wf-a");
        book.mark_lost("wf-a");
        assert!(!book.is_active("wf-a"));
        assert_eq!(book.len(), 0);
    }

    #[test]
    fn idle_entries_are_pruned() {
        let book = SessionBook::new(Duration::from_secs(60));
        book.mark_active("wf-a");
        assert_eq!(book.active_count(), 1);
        book.forget_idle(Duration::ZERO);
        assert_eq!(book.len(), 0);
        assert_eq!(book.active_count(), 0);
    }
}
