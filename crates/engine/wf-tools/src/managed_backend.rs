//! Lifecycle surface shared by managed external-capability backends.
//!
//! A managed backend owns per-execution state on behalf of model runs: a
//! desktop session for the computer backend, a task space for the browser
//! backend. Whatever the session semantics, the host needs the same four
//! lifecycle capabilities: name the backend in logs, release one
//! execution's state best-effort (never behind a human prompt), report how
//! many handles it still treats as live, and report the most recent
//! release outcome for leak debugging.
//!
//! Session models differ on purpose: the desktop session has an idle TTL
//! with probe-and-revive, the browser task space has no TTL and needs an
//! explicit finish. Those semantics stay with each driver and are not part
//! of this surface.

use async_trait::async_trait;

/// Lifecycle capabilities every managed backend offers its host.
#[async_trait]
pub trait ManagedBackend: Send + Sync {
    /// Stable backend identity, for logs and health views.
    fn backend_id(&self) -> &'static str;

    /// Best-effort release for one execution. Never fails and never asks
    /// for approval: closing must not be stuck behind a human prompt.
    /// Failures only update the recorded release outcome; the backend's
    /// own fallback (idle TTL, explicit finish) stays responsible.
    async fn release_execution(&self, execution_id: &str);

    /// Best-effort count of handles the adapter still treats as live,
    /// for observability snapshots.
    async fn live_handle_count(&self) -> usize;

    /// Outcome of the most recent best-effort release, if any.
    fn last_release(&self) -> Option<String>;
}

#[async_trait]
impl ManagedBackend for crate::predefined::computer::ComputerDriver {
    fn backend_id(&self) -> &'static str {
        "computer"
    }

    async fn release_execution(&self, execution_id: &str) {
        self.release_execution(execution_id).await
    }

    async fn live_handle_count(&self) -> usize {
        self.active_session_count()
    }

    fn last_release(&self) -> Option<String> {
        self.last_release()
    }
}

#[async_trait]
impl ManagedBackend for crate::predefined::browser::BrowserDriver {
    fn backend_id(&self) -> &'static str {
        "browser"
    }

    async fn release_execution(&self, execution_id: &str) {
        self.release_execution(execution_id).await
    }

    async fn live_handle_count(&self) -> usize {
        self.spaces_count().await
    }

    fn last_release(&self) -> Option<String> {
        self.last_release()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The browser impl names the backend and reports its live state
    /// through the unified surface. Runtime-free assertions only: the
    /// driver starts with no spaces and no release outcome.
    #[tokio::test]
    async fn the_browser_impl_reports_its_lifecycle_state() {
        let target = wf_integration::BrowserTarget {
            exe: "ego-browser".to_string(),
            server_name: None,
        };
        let driver = crate::predefined::browser::BrowserDriver::new(
            target,
            wf_integration::BrowserConfig::default(),
        );
        let backend: &dyn ManagedBackend = &driver;
        assert_eq!(backend.backend_id(), "browser");
        assert_eq!(backend.live_handle_count().await, 0);
        assert_eq!(backend.last_release(), None);
        backend.release_execution("exec-none").await;
        assert_eq!(
            backend.last_release().as_deref(),
            Some("inactive:exec-none")
        );
    }
}
