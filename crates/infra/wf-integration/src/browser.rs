//! Browser-use integration: driving ego-lite through its CLI.
//!
//! `ego-browser` exposes no MCP surface and no daemon endpoint; the only
//! programmable entry is `ego-browser nodejs`, a short-lived process per
//! invocation with all durable state (task spaces, pages) held by the
//! browser service. This module therefore owns only the transport-adjacent
//! half: the validated configuration, the executable resolution, the startup
//! probe proving the backend answers, and the failure classes a caller can
//! act on. Script semantics, risk, approval and session policy live in the
//! engine.
//!
//! Nothing here knows a Page API name on purpose: the Skill guide is
//! versioned and the service API evolves with it, so a second copy of the
//! API surface would silently drift away from what the binary accepts.

pub mod config;
pub mod error;
pub mod readiness;
pub mod resolve;

pub use config::{
    BrowserConfig, BrowserGrantScope, DEFAULT_BROWSER_BINARY, DEFAULT_BROWSER_CALL_TIMEOUT_MS,
    DEFAULT_BROWSER_COMPONENT, DEFAULT_BROWSER_SCRIPT_MAX_CHARS,
    DEFAULT_BROWSER_STARTUP_TIMEOUT_MS, DEFAULT_BROWSER_STDOUT_MAX_CHARS,
};
pub use error::BrowserError;
pub use readiness::{new_browser_readiness, BrowserReadiness, SharedBrowserReadiness};
pub use resolve::{browser_target, probe_browser, BrowserTarget};
