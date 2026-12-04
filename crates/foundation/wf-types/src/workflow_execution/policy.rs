//! Policy pause declaration carried by execution input.
//!
//! The declaration rides the execution options (same layer as tool approval
//! options) and is persisted with the execution record, so a resume rebuilds
//! the same gate without a side channel. It never enters the graph
//! definition: with the switch off the declaration is ignored and deployment
//! behavior is unchanged.

use serde::{Deserialize, Serialize};

/// Cap for a policy resume payload (serialized JSON bytes). Patches ride the
/// operator channel, never storage, so oversized payloads are rejected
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

    /// Parse a declaration from a JSON value. A missing value yields `None`
    /// (gate off) instead of a hard failure, so an execution input that
    /// predates the field keeps working.
    pub fn from_value(value: Option<&serde_json::Value>) -> Option<Self> {
        let value = value?;
        serde_json::from_value(value.clone()).ok()
    }

    /// Whether any rule would arm the gate. An enabled policy with no rules
    /// is a no-op: it cannot match anything, so callers may drop it.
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
    fn armed_policy_requires_both_switch_and_rules() {
        assert!(!PolicyPausePolicy {
            enabled: true,
            rules: Vec::new(),
        }
        .is_armed());
        assert!(PolicyPausePolicy {
            enabled: true,
            rules: vec![PolicyPauseRule::for_node_type("LLM")],
        }
        .is_armed());
    }

    #[test]
    fn declaration_parses_from_execution_input() {
        let policy = PolicyPausePolicy::from_value(Some(&serde_json::json!({
            "enabled": true,
            "rules": [{"node_id": "review"}, {"node_type": "llm"}],
        })))
        .expect("declaration parses");
        assert!(policy.matches("review", "VARIABLE"));
        assert!(policy.matches("other", "LLM"));
        assert!(PolicyPausePolicy::from_value(None).is_none());
    }
}
