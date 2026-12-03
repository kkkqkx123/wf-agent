//! Debug-mode arbitrary breakpoints (execution input, never graph).
//!
//! Breakpoints pause the coordinator before or after a named node so an
//! operator can inspect the checkpoint and resume with a variable patch.
//! They travel on builders (`WorkflowExecutor`, `WorkflowLifecycleCoordinator`,
//! `WorkflowCoordinator`), never inside the graph definition or the
//! checkpoint snapshot: deployment runs that never set them behave exactly
//! as before.

use serde::{Deserialize, Serialize};

/// Where a breakpoint stops relative to its node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DebugBreakpointPosition {
    Before,
    After,
}

impl DebugBreakpointPosition {
    /// Parse a caller-supplied position label; `None` means `before`.
    /// Unknown labels are explicit errors, never silent defaults. Only the
    /// canonical labels are accepted (`before` / `after`).
    pub fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw.map(str::trim) {
            None => Ok(Self::Before),
            Some(label) => match label.to_lowercase().as_str() {
                "before" => Ok(Self::Before),
                "after" => Ok(Self::After),
                other => Err(format!("unknown debug breakpoint position '{other}'")),
            },
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::After => "after",
        }
    }
}

/// One debug breakpoint: a node id plus a before/after position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugBreakpoint {
    pub node_id: String,
    pub position: DebugBreakpointPosition,
}

impl DebugBreakpoint {
    pub fn before(node_id: impl Into<String>) -> Self {
        Self {
            node_id: node_id.into(),
            position: DebugBreakpointPosition::Before,
        }
    }

    pub fn after(node_id: impl Into<String>) -> Self {
        Self {
            node_id: node_id.into(),
            position: DebugBreakpointPosition::After,
        }
    }
}

/// Whether any before-breakpoint matches the node about to execute.
pub fn matching_before(breakpoints: &[DebugBreakpoint], node_id: &str) -> bool {
    breakpoints.iter().any(|breakpoint| {
        breakpoint.node_id == node_id && breakpoint.position == DebugBreakpointPosition::Before
    })
}

/// Cap for a debug resume patch payload (serialized JSON bytes). Debug
/// patches ride the operator channel, never storage, so oversized payloads
/// are rejected instead of truncated.
pub const MAX_DEBUG_PATCH_BYTES: usize = 65536;

/// Whether any after-breakpoint matches the node that just succeeded.
pub fn matching_after(breakpoints: &[DebugBreakpoint], node_id: &str) -> bool {
    breakpoints.iter().any(|breakpoint| {
        breakpoint.node_id == node_id && breakpoint.position == DebugBreakpointPosition::After
    })
}

/// Drop the one-shot before-breakpoint the resumed run already satisfied:
/// the paused node must execute on resume instead of pausing again. After
/// breakpoints need no filtering (completed nodes skip without re-hitting).
pub fn without_resumed_before(
    breakpoints: Vec<DebugBreakpoint>,
    current_node_id: Option<&str>,
) -> Vec<DebugBreakpoint> {
    let Some(current) = current_node_id else {
        return breakpoints;
    };
    breakpoints
        .into_iter()
        .filter(|breakpoint| {
            !(breakpoint.node_id == current
                && breakpoint.position == DebugBreakpointPosition::Before)
        })
        .collect()
}
