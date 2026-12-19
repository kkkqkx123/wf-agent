use serde::{Deserialize, Serialize};

/// What a stopped execution does at a task boundary when the freshly
/// rendered system prompt differs from the header the carried
/// conversation was produced under.
///
/// Stricter boundaries inside a live execution are not configurable:
/// iterations of one agent run and node-to-node transitions of one
/// workflow execution never adopt a new prompt under any policy. This
/// policy only governs stopped points — a finished run followed by a
/// new user instruction, an explicit resume, or a new workflow
/// execution importing an existing conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptUpdatePolicy {
    /// Keep the active header for the new task. The candidate stays
    /// detectable at the next boundary; nothing is applied silently.
    Snapshot,
    /// Block the boundary on an explicit user decision (apply this
    /// time or keep the snapshot). Unanswered or timed-out asks defer
    /// to the snapshot instead of stalling the execution.
    Ask,
    /// Adopt the candidate at the boundary without asking. This is the
    /// historical behavior.
    #[default]
    Auto,
}

/// Host-side configuration for system prompt adoption at task
/// boundaries. Mirrors the tool approval configuration pattern: the
/// library default keeps the historical auto-apply behavior, hosts
/// opt into snapshot or ask semantics as a product decision.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PromptUpdateConfig {
    /// Boundary policy override. `None` keeps the baseline (`Auto`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<PromptUpdatePolicy>,
    /// How long an `Ask` decision may wait for an answer, in
    /// milliseconds. `None` (or `0`) waits indefinitely while an
    /// interactive responder is attached; hosts without one should set
    /// a bound so unattended runs defer instead of hanging.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_timeout_ms: Option<u64>,
    /// Compress the history produced under the previous header before
    /// adopting a new one at a task boundary. `None` (or false) keeps
    /// the boundary note only, without a summary call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compress_before_adopt: Option<bool>,
    /// Minimum number of history messages required before pre-adopt
    /// compression triggers. `None` resolves to
    /// [`DEFAULT_COMPRESS_MIN_HISTORY_MESSAGES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compress_min_history_messages: Option<usize>,
    /// How long a deferred candidate stays remembered per session, in
    /// milliseconds. `None` resolves to
    /// [`DEFAULT_DEFERRED_CANDIDATE_TTL_MS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_candidate_ttl_ms: Option<u64>,
}

/// Default history size below which pre-adopt compression never runs:
/// short conversations carry no stale-instruction bulk worth a summary
/// call.
pub const DEFAULT_COMPRESS_MIN_HISTORY_MESSAGES: usize = 20;

/// Default lifetime of a remembered deferral: one day. Hosts can
/// override the bound through `deferred_candidate_ttl_ms`.
pub const DEFAULT_DEFERRED_CANDIDATE_TTL_MS: u64 = 24 * 60 * 60 * 1000;

impl PromptUpdateConfig {
    /// Effective boundary policy with the baseline applied.
    pub fn resolved_policy(&self) -> PromptUpdatePolicy {
        self.policy.unwrap_or_default()
    }

    /// Effective ask wait bound. `None` means wait without a bound.
    pub fn resolved_ask_timeout_ms(&self) -> Option<u64> {
        self.ask_timeout_ms.filter(|ms| *ms > 0)
    }

    /// Whether history compression runs before an adoption. Only an
    /// explicit `true` enables it, keeping the historical
    /// note-only boundary behavior as the default.
    pub fn compress_before_adopt_enabled(&self) -> bool {
        self.compress_before_adopt.unwrap_or(false)
    }

    /// Effective minimum history size for pre-adopt compression.
    pub fn resolved_compress_min_history_messages(&self) -> usize {
        self.compress_min_history_messages
            .unwrap_or(DEFAULT_COMPRESS_MIN_HISTORY_MESSAGES)
    }

    /// Effective deferral memory bound. `None` (or `0`) resolves to
    /// [`DEFAULT_DEFERRED_CANDIDATE_TTL_MS`] so deferral memory is always
    /// bounded.
    pub fn resolved_deferred_candidate_ttl_ms(&self) -> u64 {
        self.deferred_candidate_ttl_ms
            .filter(|ms| *ms > 0)
            .unwrap_or(DEFAULT_DEFERRED_CANDIDATE_TTL_MS)
    }
}

/// Validate a prompt update configuration at load time. The policy is
/// an enum, so an unknown policy string already fails deserialization;
/// this guards the numeric knobs whose semantics a silent fallback
/// would hide.
pub fn validate_prompt_update_config(config: &PromptUpdateConfig) -> Result<(), String> {
    if config.compress_min_history_messages == Some(0) {
        return Err("prompt_update.compress_min_history_messages must be at least 1".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_stays_auto() {
        let config = PromptUpdateConfig::default();
        assert_eq!(config.resolved_policy(), PromptUpdatePolicy::Auto);
        assert_eq!(config.resolved_ask_timeout_ms(), None);
    }

    #[test]
    fn explicit_policy_and_timeout_resolve() {
        let config = PromptUpdateConfig {
            policy: Some(PromptUpdatePolicy::Ask),
            ask_timeout_ms: Some(30_000),
            ..PromptUpdateConfig::default()
        };
        assert_eq!(config.resolved_policy(), PromptUpdatePolicy::Ask);
        assert_eq!(config.resolved_ask_timeout_ms(), Some(30_000));
    }

    #[test]
    fn zero_timeout_means_unbounded() {
        let config = PromptUpdateConfig {
            policy: Some(PromptUpdatePolicy::Snapshot),
            ask_timeout_ms: Some(0),
            ..PromptUpdateConfig::default()
        };
        assert_eq!(config.resolved_policy(), PromptUpdatePolicy::Snapshot);
        assert_eq!(config.resolved_ask_timeout_ms(), None);
    }

    #[test]
    fn compression_and_deferral_knobs_resolve_with_defaults() {
        let config = PromptUpdateConfig::default();
        assert!(!config.compress_before_adopt_enabled());
        assert_eq!(
            config.resolved_compress_min_history_messages(),
            DEFAULT_COMPRESS_MIN_HISTORY_MESSAGES
        );
        assert_eq!(
            config.resolved_deferred_candidate_ttl_ms(),
            DEFAULT_DEFERRED_CANDIDATE_TTL_MS
        );

        let config = PromptUpdateConfig {
            compress_before_adopt: Some(true),
            compress_min_history_messages: Some(7),
            deferred_candidate_ttl_ms: Some(60_000),
            ..PromptUpdateConfig::default()
        };
        assert!(config.compress_before_adopt_enabled());
        assert_eq!(config.resolved_compress_min_history_messages(), 7);
        assert_eq!(config.resolved_deferred_candidate_ttl_ms(), 60_000);
        assert!(validate_prompt_update_config(&config).is_ok());
    }

    #[test]
    fn zero_compression_threshold_fails_validation() {
        let config = PromptUpdateConfig {
            compress_min_history_messages: Some(0),
            ..PromptUpdateConfig::default()
        };
        assert!(validate_prompt_update_config(&config).is_err());
    }

    #[test]
    fn unknown_policy_string_fails_to_parse() {
        let parsed: Result<PromptUpdateConfig, _> = toml::from_str("policy = \"sometimes\"");
        assert!(parsed.is_err());
    }
}
