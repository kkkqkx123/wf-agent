//! Replays the tool catalogues real drivers advertise through the policy
//! table.
//!
//! The contract test drives a stub whose annotations were, until recently,
//! friendlier than the truth: it called `click` non-destructive and
//! idempotent while cua-driver calls it destructive and not
//! idempotent. A policy rule that only holds for invented annotations passes
//! there and fails in production, so this test reads
//! `tests/fixtures/cua-driver-0.74.2-tools.json` (66 tools, Linux debug build)
//! and `tests/fixtures/cua-driver-0.73.7-tools.json` (63 tools, Windows host
//! via WSL interop) and asserts *invariants* rather than a
//! per-tool snapshot: a driver that adds a tool should not turn this red, a
//! driver that changes what an existing tool means should.

use serde_json::Value;

use wf_tools::mcp::McpToolAnnotations;
use wf_tools::predefined::computer::{policy_for, static_policy, ComputerToolPolicy};
use wf_types::tool::{ToolExposure, ToolRiskLevel};

/// One advertised tool with the hints the adapter merges.
struct Advertised {
    name: String,
    annotations: McpToolAnnotations,
}

impl Advertised {
    fn policy(&self) -> ComputerToolPolicy {
        policy_for(&self.name, Some(&self.annotations))
    }

    /// Whether the driver claims the tool does more than read.
    fn claims_writes(&self) -> bool {
        self.annotations.read_only != Some(true)
    }
}

fn load_fixture(raw: &str) -> Vec<Advertised> {
    let doc: Value = serde_json::from_str(raw).expect("fixture parses");
    let tools = doc["tools"].as_array().expect("fixture lists tools");
    assert!(!tools.is_empty(), "fixture is empty");
    tools
        .iter()
        .map(|tool| {
            let name = tool["name"].as_str().expect("tool name").to_string();
            let hints = &tool["annotations"];
            Advertised {
                name,
                annotations: McpToolAnnotations {
                    read_only: hints["readOnlyHint"].as_bool(),
                    destructive: hints["destructiveHint"].as_bool(),
                    idempotent: hints["idempotentHint"].as_bool(),
                    open_world: hints["openWorldHint"].as_bool(),
                },
            }
        })
        .collect()
}

fn advertised_tools() -> Vec<Advertised> {
    let mut tools = load_fixture(include_str!("fixtures/cua-driver-0.74.2-tools.json"));
    tools.extend(load_fixture(include_str!(
        "fixtures/cua-driver-0.73.7-tools.json"
    )));
    tools
}

fn find<'a>(tools: &'a [Advertised], name: &str) -> &'a Advertised {
    tools
        .iter()
        .find(|tool| tool.name == name)
        .unwrap_or_else(|| panic!("the fixture has no `{name}`"))
}

/// A tool that can move the pointer, the keyboard or a window must never run
/// beside another one: two calls cannot share one cursor. The driver marks
/// every such tool `readOnlyHint = false`, which is the only signal that
/// survives into the typed MCP tool, so a tool the table has never seen has to
/// follow that claim rather than a name list that goes stale with every driver
/// release.
#[test]
fn a_write_claim_the_table_does_not_know_about_still_serializes() {
    let mut unserialized = Vec::new();
    let mut unlisted = 0usize;
    for tool in advertised_tools() {
        let listed = static_policy(&tool.name);
        if listed.is_some() {
            continue;
        }
        unlisted += 1;
        if tool.claims_writes() && !tool.policy().input {
            unserialized.push(tool.name);
        }
    }
    assert!(unlisted > 0, "the fixture no longer exercises this rule");
    assert!(
        unserialized.is_empty(),
        "these tools write to the desktop but were left out of the input lane: {unserialized:?}"
    );
}

/// The tools the table does list as input keep their lane even if the driver
/// stops advertising a hint. The claim may add serialization, never remove it.
#[test]
fn the_listed_input_tools_keep_their_lane() {
    let tools = advertised_tools();
    for tool in &tools {
        let Some(listed) = static_policy(&tool.name) else {
            continue;
        };
        if listed.input {
            assert!(
                tool.policy().input,
                "`{}` left the input lane the table put it in",
                tool.name
            );
        }
    }
}

/// The converse: a read needs no lane. Serializing observations would put a
/// screenshot behind every keystroke for no benefit.
#[test]
fn no_read_only_tool_takes_the_input_lane() {
    for tool in advertised_tools() {
        if tool.annotations.read_only == Some(true) {
            assert!(
                !tool.policy().input,
                "{} claims it only reads, yet takes the input lane",
                tool.name
            );
        }
    }
}

/// The top of the risk ladder is reserved for what the table deliberately
/// calls irreversible. If a plain click lands there, the ladder has six levels
/// and no discrimination, and every policy that selects on `Execute` silently
/// stops matching anything.
#[test]
fn the_driver_cannot_lift_an_input_tool_to_the_top_of_the_ladder() {
    let tools = advertised_tools();
    for name in [
        "click",
        "type_text",
        "press_key",
        "hotkey",
        "clipboard_write",
    ] {
        let policy = find(&tools, name).policy();
        assert_eq!(
            policy.risk,
            ToolRiskLevel::Execute,
            "`{name}` is a plain desktop action, not a system-level one (got {:?})",
            policy.risk
        );
        assert!(policy.manual_gate, "`{name}` still needs a human");
        assert_eq!(policy.exposure, ToolExposure::Direct, "`{name}`");
    }
}

/// No visible input tool sits at the top of the ladder. Hidden tools may: the
/// table deliberately marks them irreversible and keeps them out of reach.
#[test]
fn no_visible_input_tool_sits_at_the_system_level() {
    let mut stranded = Vec::new();
    for tool in advertised_tools() {
        let policy = tool.policy();
        if policy.risk == ToolRiskLevel::System
            && policy.input
            && policy.exposure != ToolExposure::Hidden
        {
            stranded.push(tool.name);
        }
    }
    assert!(
        stranded.is_empty(),
        "an unknown write was classified as a system-level operation: {stranded:?}"
    );
}

/// An unlisted write is an execution, not a read and not a system-level
/// operation: it stays discovery-only, gated and serialized.
#[test]
fn an_unlisted_write_is_an_execution_that_fails_closed() {
    let tools = advertised_tools();
    let mut checked = 0usize;
    for tool in &tools {
        if static_policy(&tool.name).is_some() {
            continue;
        }
        checked += 1;
        let policy = tool.policy();
        assert_eq!(
            policy.risk,
            ToolRiskLevel::Execute,
            "`{}` is an action, not an irreversible operation",
            tool.name
        );
        assert_eq!(policy.exposure, ToolExposure::Discoverable, "{}", tool.name);
        assert!(policy.manual_gate, "{}", tool.name);
    }
    assert!(checked > 0, "the fixture no longer exercises this rule");
}

/// Nothing at the top of the ladder runs without a human, except the tools the
/// table explicitly certifies as content-free or as session bookkeeping.
#[test]
fn the_system_level_is_always_gated() {
    let mut ungated = Vec::new();
    for tool in advertised_tools() {
        let policy = tool.policy();
        if policy.risk == ToolRiskLevel::System && !policy.manual_gate {
            ungated.push(tool.name);
        }
    }
    assert!(
        ungated.is_empty(),
        "system-level tools running unattended: {ungated:?}"
    );
}

/// A screenshot is read-only for the driver and the widest exposure here, so
/// the table must be able to overrule a weaker claim.
#[test]
fn a_snapshot_keeps_its_gate_and_its_direct_exposure() {
    let tools = advertised_tools();
    for name in ["get_window_state", "get_desktop_state"] {
        let policy = find(&tools, name).policy();
        assert_eq!(policy.risk, ToolRiskLevel::System, "`{name}`");
        assert!(policy.manual_gate, "`{name}` shows the screen");
        assert!(!policy.input, "`{name}` does not drive input");
        assert_eq!(policy.exposure, ToolExposure::Direct, "`{name}`");
    }
}

/// The session tools are the adapter's own bookkeeping. `end_session` is
/// destructive in the driver's vocabulary because it tears down UI state; it
/// is not data loss, and gating it would produce the worst combination on
/// offer: the top of the ladder, exposed directly, with no human.
#[test]
fn session_bookkeeping_stays_ungated() {
    let tools = advertised_tools();
    for name in [
        "start_session",
        "get_session",
        "list_sessions",
        "end_session",
    ] {
        let policy = find(&tools, name).policy();
        assert_eq!(policy.risk, ToolRiskLevel::ReadOnly, "`{name}`");
        assert!(!policy.manual_gate, "`{name}` must not ask a human");
        assert!(!policy.input, "`{name}` does not drive input");
        assert_eq!(policy.exposure, ToolExposure::Direct, "`{name}`");
    }
}

/// The tools the table hides stay hidden: they are reachable only through an
/// explicit allow entry in the configuration.
#[test]
fn the_dangerous_tools_stay_out_of_reach() {
    let tools = advertised_tools();
    for name in ["run_script", "kill_app", "set_config", "start_recording"] {
        assert_eq!(
            find(&tools, name).policy().exposure,
            ToolExposure::Hidden,
            "`{name}` must not be advertised"
        );
    }
}

/// A diagnostic dump is an observation, not an action: it stays readable,
/// gated and directly visible without taking the input lane. This locks the
/// Windows 0.73.7-only `debug_window_info` entry, which the 0.74.2 fixture
/// does not contain.
#[test]
fn diagnostic_reads_stay_gated_and_direct() {
    let tools = advertised_tools();
    let policy = find(&tools, "debug_window_info").policy();
    assert_eq!(policy.risk, ToolRiskLevel::ReadOnly);
    assert!(policy.manual_gate);
    assert!(!policy.input);
    assert_eq!(policy.exposure, ToolExposure::Direct);
}

/// Prints the distribution this driver produces. Not an assertion: the numbers
/// move every time the driver ships, and a test that pins them would fail for
/// the wrong reason.
#[test]
fn report_the_current_distribution() {
    let tools = advertised_tools();
    let mut by_risk = std::collections::BTreeMap::new();
    let mut by_exposure = std::collections::BTreeMap::new();
    let mut gated = 0usize;
    let mut serialized = 0usize;
    for tool in &tools {
        let policy = tool.policy();
        *by_risk.entry(format!("{:?}", policy.risk)).or_insert(0) += 1;
        *by_exposure
            .entry(format!("{:?}", policy.exposure))
            .or_insert(0) += 1;
        gated += usize::from(policy.manual_gate);
        serialized += usize::from(policy.input);
    }
    println!(
        "{} tools | risk {by_risk:?} | exposure {by_exposure:?} | gated {gated} | serialized {serialized}",
        tools.len()
    );
}
