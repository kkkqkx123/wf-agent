//! Lightweight policy pause gate at node boundaries.
//!
//! The declaration itself lives in the base types (`wf-types` execution
//! options) because it is execution input: it rides the options that are
//! persisted with the record, so a resume rebuilds the same gate instead of
//! keeping a side channel. With the switch off the declaration is ignored and
//! deployment behavior is unchanged. A hit freezes the run before the node
//! executes, snapshots through the checkpoint channel, and resumes with an
//! optional variable patch.

pub use wf_types::workflow_execution::{
    PolicyPausePolicy, PolicyPauseRule, MAX_POLICY_PAUSE_PATCH_BYTES,
};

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
