//! Static policy for desktop tools.
//!
//! The catalogue itself is discovered at assembly time - the driver adds and
//! merges tools between patch releases, so a copied tool list would rot. What
//! is copied here is only the judgement that no machine-readable field
//! carries: how much risk a desktop action represents for *this* agent, and
//! how it should be surfaced.
//!
//! Two independent scales meet here. The framework's risk levels describe
//! side effects and reach; the driver's own classes describe information
//! exposure and reversibility. Neither can replace the other, so the static
//! table and the discovered annotations are merged by taking the stricter
//! answer.

use wf_types::tool::{ToolExposure, ToolRiskLevel};

use crate::mcp::rmcp_client::McpToolAnnotations;

/// Policy attached to one discovered tool.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ComputerToolPolicy {
    pub risk: ToolRiskLevel,
    pub exposure: ToolExposure,
    /// Escalate every call to a human. Observation is gated too: a screenshot
    /// of the user's desktop is not a harmless read.
    pub manual_gate: bool,
    /// Whether the tool drives the pointer, the keyboard or window geometry
    /// and therefore has to run under the shared input lock.
    pub input: bool,
}

impl ComputerToolPolicy {
    const fn new(
        risk: ToolRiskLevel,
        exposure: ToolExposure,
        manual_gate: bool,
        input: bool,
    ) -> Self {
        Self {
            risk,
            exposure,
            manual_gate,
            input,
        }
    }
}

/// Tools that carry no user content and change nothing: safe to call without
/// a human in the loop.
const CONTENT_FREE: &[&str] = &[
    "get_screen_size",
    "get_cursor_position",
    "get_session",
    "list_sessions",
    "start_session",
    "end_session",
    "get_config",
    "health_report",
    "get_guide",
];

/// Reads that expose screen content, the clipboard or the installed
/// application list. Read-only in the side-effect sense, but they must not be
/// approved automatically.
const CONTENT_READS: &[&str] = &[
    "list_apps",
    "list_windows",
    "clipboard_read",
    "verify_state",
    "check_permissions",
];

/// Reads whose result is a full desktop or window snapshot: the widest
/// information exposure in the tool set.
const SNAPSHOT_READS: &[&str] = &["get_window_state", "get_desktop_state"];

/// Tools that drive input or window geometry. They share one desktop, so
/// concurrent calls would interleave clicks and keystrokes.
const INPUT_TOOLS: &[&str] = &[
    "click",
    "drag",
    "scroll",
    "move_cursor",
    "type_text",
    "press_key",
    "hotkey",
    "clipboard_write",
    "invoke_menu",
    "set_window_frame",
    "launch_app",
];

/// Low-frequency tools that would cost schema space without being used every
/// turn.
const DISCOVERABLE: &[&str] = &[
    "run_steps",
    "get_agent_cursor_state",
    "set_agent_cursor_enabled",
    "set_agent_cursor_motion",
    "set_agent_cursor_theme",
    "set_agent_cursor_badge",
    "parse_visual_regions",
];

/// Destructive, irreversible, self-configuring or continuously recording.
/// Reachable only through an explicit allow entry in the configuration.
const HIDDEN: &[&str] = &[
    "run_script",
    "kill_app",
    "set_config",
    "install_extension",
    "install_ffmpeg",
    "replay_trajectory",
    "start_recording",
    "stop_recording",
];

/// Static policy for a known tool, or the fail-closed default for a tool this
/// table has never seen.
pub fn static_policy(name: &str) -> Option<ComputerToolPolicy> {
    if CONTENT_FREE.contains(&name) {
        return Some(ComputerToolPolicy::new(
            ToolRiskLevel::ReadOnly,
            ToolExposure::Direct,
            false,
            false,
        ));
    }
    if CONTENT_READS.contains(&name) {
        return Some(ComputerToolPolicy::new(
            ToolRiskLevel::ReadOnly,
            ToolExposure::Direct,
            true,
            false,
        ));
    }
    if SNAPSHOT_READS.contains(&name) {
        return Some(ComputerToolPolicy::new(
            ToolRiskLevel::System,
            ToolExposure::Direct,
            true,
            false,
        ));
    }
    if INPUT_TOOLS.contains(&name) {
        return Some(ComputerToolPolicy::new(
            ToolRiskLevel::Execute,
            ToolExposure::Direct,
            true,
            true,
        ));
    }
    if DISCOVERABLE.contains(&name) {
        let input = name == "run_steps";
        return Some(ComputerToolPolicy::new(
            ToolRiskLevel::Execute,
            ToolExposure::Discoverable,
            true,
            input,
        ));
    }
    if HIDDEN.contains(&name) {
        return Some(ComputerToolPolicy::new(
            ToolRiskLevel::System,
            ToolExposure::Hidden,
            true,
            name == "run_script",
        ));
    }
    None
}

/// Policy for a discovered tool: the static table merged with what the driver
/// advertises, taking the stricter answer on both axes.
pub fn policy_for(name: &str, annotations: Option<&McpToolAnnotations>) -> ComputerToolPolicy {
    let annotated = annotation_risk(annotations);
    match static_policy(name) {
        // Absent hints say nothing, so the static table stands on its own; a
        // present hint can only raise the level.
        Some(policy) => ComputerToolPolicy {
            risk: annotated.map_or(policy.risk, |risk| stricter(policy.risk, risk)),
            ..policy
        },
        // A tool this table has never seen: fail closed on every axis.
        None => ComputerToolPolicy::new(
            annotated.map_or(ToolRiskLevel::System, |risk| {
                stricter(ToolRiskLevel::System, risk)
            }),
            ToolExposure::Discoverable,
            true,
            false,
        ),
    }
}

/// Risk implied by the driver's own annotations, when it makes a claim.
///
/// `None` means the driver said nothing; it never means "safe". Tools that
/// declare themselves read-only are the only ones whose claim can lower the
/// static answer, and even then the static table still wins when stricter.
fn annotation_risk(annotations: Option<&McpToolAnnotations>) -> Option<ToolRiskLevel> {
    let annotations = annotations?;
    if annotations.read_only == Some(true) {
        return Some(ToolRiskLevel::ReadOnly);
    }
    if annotations.destructive == Some(true) {
        return Some(ToolRiskLevel::System);
    }
    if annotations.read_only == Some(false) {
        return Some(ToolRiskLevel::Execute);
    }
    None
}

/// Ordering used to merge two risk levels: the higher rank wins.
fn rank(risk: ToolRiskLevel) -> u8 {
    match risk {
        ToolRiskLevel::ReadOnly => 0,
        ToolRiskLevel::Interaction => 1,
        ToolRiskLevel::Network => 2,
        ToolRiskLevel::Write => 3,
        ToolRiskLevel::Mcp => 4,
        ToolRiskLevel::Execute => 5,
        ToolRiskLevel::System => 6,
    }
}

fn stricter(left: ToolRiskLevel, right: ToolRiskLevel) -> ToolRiskLevel {
    if rank(left) >= rank(right) {
        left
    } else {
        right
    }
}

/// Exposure after the operator's allow/deny lists are applied.
///
/// A hidden tool is downgraded to discoverable when it is explicitly allowed:
/// reachable through `general` without permanently occupying schema space.
/// Denied tools are dropped by the caller before this runs.
pub fn exposure_for(policy: ComputerToolPolicy, explicitly_allowed: bool) -> ToolExposure {
    match policy.exposure {
        ToolExposure::Hidden if explicitly_allowed => ToolExposure::Discoverable,
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn annotations(read_only: Option<bool>, destructive: Option<bool>) -> McpToolAnnotations {
        McpToolAnnotations {
            read_only,
            destructive,
            idempotent: None,
            open_world: None,
        }
    }

    #[test]
    fn content_free_tools_need_no_gate() {
        let policy = policy_for("get_screen_size", None);
        assert_eq!(policy.risk, ToolRiskLevel::ReadOnly);
        assert!(!policy.manual_gate);
        assert_eq!(policy.exposure, ToolExposure::Direct);
    }

    #[test]
    fn observation_is_gated_because_it_shows_the_screen() {
        for name in [
            "get_window_state",
            "get_desktop_state",
            "list_apps",
            "clipboard_read",
        ] {
            let policy = policy_for(name, Some(&annotations(Some(true), None)));
            assert!(policy.manual_gate, "{name}");
            assert!(!policy.input, "{name}");
        }
        assert_eq!(
            policy_for("get_window_state", None).risk,
            ToolRiskLevel::System
        );
        assert_eq!(policy_for("list_apps", None).risk, ToolRiskLevel::ReadOnly);
    }

    #[test]
    fn input_tools_are_execute_and_serialized() {
        for name in ["click", "type_text", "hotkey", "launch_app"] {
            let policy = policy_for(name, None);
            assert_eq!(policy.risk, ToolRiskLevel::Execute, "{name}");
            assert!(policy.input, "{name}");
            assert!(policy.manual_gate, "{name}");
        }
    }

    #[test]
    fn destructive_hint_raises_the_risk() {
        let policy = policy_for("click", Some(&annotations(Some(false), Some(true))));
        assert_eq!(policy.risk, ToolRiskLevel::System);
        assert!(policy.input);
    }

    #[test]
    fn an_unknown_tool_fails_closed() {
        let policy = policy_for("teleport_cursor", None);
        assert_eq!(policy.risk, ToolRiskLevel::System);
        assert_eq!(policy.exposure, ToolExposure::Discoverable);
        assert!(policy.manual_gate);
    }

    #[test]
    fn hidden_tools_need_an_explicit_allow_to_be_reachable() {
        let policy = policy_for("run_script", None);
        assert_eq!(policy.exposure, ToolExposure::Hidden);
        assert_eq!(exposure_for(policy, false), ToolExposure::Hidden);
        assert_eq!(exposure_for(policy, true), ToolExposure::Discoverable);
    }

    #[test]
    fn stricter_of_two_levels_wins() {
        assert_eq!(
            stricter(ToolRiskLevel::ReadOnly, ToolRiskLevel::System),
            ToolRiskLevel::System
        );
        assert_eq!(
            stricter(ToolRiskLevel::Execute, ToolRiskLevel::ReadOnly),
            ToolRiskLevel::Execute
        );
    }
}
