//! ACP client for wf-agent: connects to external ACP agents as a client,
//! drives their sessions and turns, and routes their reverse requests
//! (permission, filesystem, terminal) to host implementations supplied by
//! the calling engine.

pub mod capabilities;
pub mod connection;
pub mod error;
pub mod host;
pub mod mapping;
pub mod process;
pub mod session;

pub use connection::{AcpClientCapabilities, AcpConnectionManager, BackgroundTurnRecord};
pub use error::{AcpError, AcpResult};
pub use host::{
    AcpHost, AcpPermissionDecision, AcpPermissionOptionInfo, AcpPermissionRequest,
    AcpTerminalCreateRequest, AcpTerminalExitStatus, AcpTerminalOutput,
};
pub use session::{
    AcpConfigOptionSelection, AcpPromptOutcome, AcpPromptRequest, AcpSessionSelection,
};
