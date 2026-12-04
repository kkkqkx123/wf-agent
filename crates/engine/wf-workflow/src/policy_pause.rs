//! Lightweight policy pause gate at node boundaries.
//!
//! The pause policy is execution input (same layer as tool approval
//! options), keyed by node id or node type. It never enters the graph
//! definition and is never stored with the graph: with the switch off the
//! declaration is ignored and deployment behavior is unchanged. A hit
//! freezes the run before the node executes, snapshots through the
//! checkpoint channel, and resumes with an optional variable patch.

use serde::{Deserialize, Serialize};

/// Cap for a policy resume payload (serialized JSON bytes). Patches ride
/// the operator channel, never storage, so oversized payloads are rejected
/// instead of truncated.
pub const MAX_POLICY_PAUSE_PATCH_BYTES: usize = 65536;

/// One policy rule: pause when the node id or the node type matches.
/// Either field may be absent; a rule with both absent never matches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyPauseRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_type: Option<String>,
}

impl PolicyPauseRule {
    pub fn for_node(node_id: impl Into<String>) -> Self {
        Self {
            node_id: Some(node_id.into()),
            node_type: None,
        }
    }

    pub fn for_node_type(node_type: impl Into<String>) -> Self {
        Self {
            node_id: None,
            node_type: Some(node_type.into()),
        }
    }

    pub fn matches(&self, node_id: &str, node_type: &str) -> bool {
        if let Some(ref want) = self.node_id {
            if want == node_id {
                return true;
            }
        }
        if let Some(ref want) = self.node_type {
            if want.eq_ignore_ascii_case(node_type) {
                return true;
            }
        }
        false
    }
}

/// Execution-input pause policy. `enabled == false` ignores all rules so a
/// deployed run without the switch behaves exactly as before.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyPausePolicy {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub rules: Vec<PolicyPauseRule>,
}

impl PolicyPausePolicy {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            rules: Vec::new(),
        }
    }

    pub fn is_armed(&self) -> bool {
        self.enabled && !self.rules.is_empty()
    }

    /// Whether the gate fires for the node about to execute.
    pub fn matches(&self, node_id: &str, node_type: &str) -> bool {
        if !self.is_armed() {
            return false;
        }
        self.rules
            .iter()
            .any(|rule| rule.matches(node_id, node_type))
    }
}

/// Validate a policy resume patch: top-level injectable names only, payload
/// under the size cap. Type declarations gate the values at the resume
/// entry point, not here.
pub fn validate_policy_patch_size(
    patch: &std::collections::HashMap<String, serde_json::Value>,
) -> Result<(), String> {
    for name in patch.keys() {
        crate::entity::validate_injection_variable_name(name)?;
    }
    let bytes = serde_json::to_vec(patch).map(|b| b.len()).unwrap_or(0);
    if bytes > MAX_POLICY_PAUSE_PATCH_BYTES {
        return Err(format!(
            "policy pause payload ({} bytes) exceeds the {} byte cap",
            bytes, MAX_POLICY_PAUSE_PATCH_BYTES
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_policy_never_matches() {
        let policy = PolicyPausePolicy {
            enabled: false,
            rules: vec![PolicyPauseRule::for_node("a")],
        };
        assert!(!policy.matches("a", "VARIABLE"));
    }

    #[test]
    fn rules_match_by_id_or_type() {
        let policy = PolicyPausePolicy {
            enabled: true,
            rules: vec![
                PolicyPauseRule::for_node("review"),
                PolicyPauseRule::for_node_type("LLM"),
            ],
        };
        assert!(policy.matches("review", "VARIABLE"));
        assert!(policy.matches("other", "llm"));
        assert!(!policy.matches("other", "VARIABLE"));
    }

    #[test]
    fn oversized_patch_is_rejected() {
        let mut patch = std::collections::HashMap::new();
        patch.insert(
            "k".to_string(),
            serde_json::Value::String("x".repeat(70000)),
        );
        assert!(validate_policy_patch_size(&patch).is_err());
    }
}
