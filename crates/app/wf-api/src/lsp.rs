//! LSP application facade: pooled language-server sessions exposed to
//! transports. The pool key is `(project_id, server_id, root)` so
//! multi-language and nested projects keep independent servers; the
//! manager is a process-wide singleton mirroring the PTY manager.

pub mod companion;
pub mod encoding;
pub mod manager;
pub mod trust;
pub mod uri;
pub mod watch;

pub use manager::{
    global_manager, EnsureLspSession, LspApiError, LspApiResult, LspManager, LspSessionInfo,
    LspSessionStatus, LspStatusView, TrustAction,
};
