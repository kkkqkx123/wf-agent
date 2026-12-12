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
    /// Whether re-issuing this call after a lost session is harmless. Kept
    /// separate from `risk`: a screenshot is the widest information exposure
    /// and still perfectly safe to take twice.
    pub replay: bool,
}

impl ComputerToolPolicy {
    const fn new(
        risk: ToolRiskLevel,
        exposure: ToolExposure,
        manual_gate: bool,
        input: bool,
        replay: bool,
    ) -> Self {
        Self {
            risk,
            exposure,
            manual_gate,
            input,
            replay,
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
    "debug_window_info",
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

/// Tools that describe the adapter's own session rather than the desktop.
///
/// They are exempt from the annotation merge: the driver marks them
/// destructive because ending a session destroys UI state, which says nothing
/// about data loss, and none of them touch the pointer or the keyboard.
const SESSION_TOOLS: &[&str] = &[
    "start_session",
    "get_session",
    "list_sessions",
    "end_session",
];

/// Static policy for a known tool, or `None` when the table has never seen it.
pub fn static_policy(name: &str) -> Option<ComputerToolPolicy> {
    if CONTENT_FREE.contains(&name) {
        return Some(ComputerToolPolicy::new(
            ToolRiskLevel::ReadOnly,
            ToolExposure::Direct,
            false,
            false,
            true,
        ));
    }
    if CONTENT_READS.contains(&name) {
        return Some(ComputerToolPolicy::new(
            ToolRiskLevel::ReadOnly,
            ToolExposure::Direct,
            true,
            false,
            true,
        ));
    }
    if SNAPSHOT_READS.contains(&name) {
        return Some(ComputerToolPolicy::new(
            ToolRiskLevel::System,
            ToolExposure::Direct,
            true,
            false,
            true,
        ));
    }
    if INPUT_TOOLS.contains(&name) {
        return Some(ComputerToolPolicy::new(
            ToolRiskLevel::Execute,
            ToolExposure::Direct,
            true,
            true,
            false,
        ));
    }
    if DISCOVERABLE.contains(&name) {
        let input = name == "run_steps";
        return Some(ComputerToolPolicy::new(
            ToolRiskLevel::Execute,
            ToolExposure::Discoverable,
            true,
            input,
            false,
        ));
    }
    if HIDDEN.contains(&name) {
        return Some(ComputerToolPolicy::new(
            ToolRiskLevel::System,
            ToolExposure::Hidden,
            true,
            name == "run_script",
            false,
        ));
    }
    None
}

/// Policy for a discovered tool: the static table merged with what the driver
/// advertises, taking the stricter answer on both axes.
pub fn policy_for(name: &str, annotations: Option<&McpToolAnnotations>) -> ComputerToolPolicy {
    let known = static_policy(name);
    if SESSION_TOOLS.contains(&name) {
        return known.unwrap_or_else(|| unlisted(annotations));
    }

    let annotated = annotation_risk(annotations);
    match known {
        // Absent hints say nothing, so the static table stands on its own; a
        // present hint can only raise the level.
        Some(policy) => {
            report_drift(name, policy.risk, annotated);
            ComputerToolPolicy {
                risk: annotated.map_or(policy.risk, |risk| stricter(policy.risk, risk)),
                // A tool the driver says is not read-only drives the desktop,
                // whether or not the table lists it: two calls cannot share
                // one cursor.
                input: policy.input || drives_input(annotations),
                ..policy
            }
        }
        None => unlisted(annotations),
    }
}

/// Policy for a tool this table has never seen.
///
/// Unknown is not the same as dangerous. The risk sits at `Execute`: a tool
/// the driver ships is expected to act on the desktop, which is an execution,
/// not an irreversible system-level change. `System` stays reserved for the
/// entries the table deliberately marks as such. Nothing else is assumed: the
/// tool is reachable only through discovery and every call is gated.
/// Serialization follows the driver's own read-only claim, because a tool
/// that was never classified is exactly the one that must not run beside
/// another.
fn unlisted(annotations: Option<&McpToolAnnotations>) -> ComputerToolPolicy {
    ComputerToolPolicy::new(
        ToolRiskLevel::Execute,
        ToolExposure::Discoverable,
        true,
        drives_input(annotations),
        // An unlisted tool is only replayed when the driver itself says it is
        // idempotent; being a read is not something we can assume here.
        false,
    )
}

/// Whether the driver's annotations claim the tool moves the pointer, the
/// keyboard or a window.
///
/// Silence counts as movement: the read-only claim is the only one that can
/// take a tool out of the input lane.
fn drives_input(annotations: Option<&McpToolAnnotations>) -> bool {
    annotations.and_then(|annotations| annotations.read_only) != Some(true)
}

/// Log where the driver's annotations disagree with the static table.
///
/// The table deliberately overrules a weaker claim (a screenshot is read-only
/// for the driver and still the widest exposure here), so that direction is
/// debug-level. A stronger claim means the table is stale for this driver
/// version, which is worth a warning at startup.
fn report_drift(name: &str, declared: ToolRiskLevel, annotated: Option<ToolRiskLevel>) {
    let Some(annotated) = annotated else {
        return;
    };
    if rank(annotated) > rank(declared) {
        tracing::warn!(
            tool = name,
            declared = ?declared,
            annotated = ?annotated,
            "computer tool annotations raise the risk this table declares"
        );
    } else if annotated != declared {
        tracing::debug!(
            tool = name,
            declared = ?declared,
            annotated = ?annotated,
            "the static policy overrides the driver's annotation"
        );
    }
}

/// Risk implied by the driver's own annotations, when it makes a claim.
///
/// `None` means the driver said nothing; it never means "safe". Tools that
/// declare themselves read-only are the only ones whose claim can lower the
/// static answer, and even then the static table still wins when stricter.
///
/// `destructive` means "this call has a physical side effect", which the
/// driver sets on every tool that touches the desktop. That is an execution,
/// not a system-level operation: the levels above it stay reserved for the
/// irreversible entries of the static table.
fn annotation_risk(annotations: Option<&McpToolAnnotations>) -> Option<ToolRiskLevel> {
    let annotations = annotations?;
    if annotations.read_only == Some(true) {
        return Some(ToolRiskLevel::ReadOnly);
    }
    if annotations.destructive == Some(true) {
        return Some(ToolRiskLevel::Execute);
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
    fn destructive_hint_stays_below_the_system_level() {
        // The driver marks every tool that touches the desktop destructive;
        // treating that as a system-level operation flattens the whole ladder.
        let policy = policy_for("click", Some(&annotations(Some(false), Some(true))));
        assert_eq!(policy.risk, ToolRiskLevel::Execute);
        assert!(policy.input);
    }

    #[test]
    fn session_tools_ignore_the_driver_annotations() {
        for name in [
            "start_session",
            "get_session",
            "list_sessions",
            "end_session",
        ] {
            let policy = policy_for(name, Some(&annotations(Some(false), Some(true))));
            assert_eq!(policy.risk, ToolRiskLevel::ReadOnly, "{name}");
            assert!(!policy.manual_gate, "{name}");
            assert!(!policy.input, "{name}");
            assert_eq!(policy.exposure, ToolExposure::Direct, "{name}");
        }
    }

    #[test]
    fn a_tool_the_table_never_listed_is_still_serialized() {
        // `double_click` is absent from the input table, yet the driver says
        // it is not read-only, which is enough to keep it out of a parallel
        // call. Silence is not a read-only claim either.
        for annotations in [Some(annotations(Some(false), Some(true))), None] {
            let policy = policy_for("double_click", annotations.as_ref());
            assert!(policy.input);
            assert_eq!(policy.exposure, ToolExposure::Discoverable);
            assert!(policy.manual_gate);
        }
        let reads = policy_for("read_telemetry", Some(&annotations(Some(true), None)));
        assert!(!reads.input);
    }

    #[test]
    fn an_unknown_tool_is_an_execution_but_stays_gated() {
        let policy = policy_for("teleport_cursor", None);
        assert_eq!(policy.risk, ToolRiskLevel::Execute);
        assert_eq!(policy.exposure, ToolExposure::Discoverable);
        assert!(policy.manual_gate);
        assert!(policy.input);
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
