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
    #[default]
    Ask,
    /// Adopt the candidate at the boundary without asking. Only
    /// entered by explicit configuration: the library default is
    /// `Ask`, so an unconfigured deployment never silently adopts a
    /// prompt changed by a template edit or a file write.
    Auto,
}

/// Host-side configuration for system prompt adoption at task
/// boundaries. Mirrors the tool approval configuration pattern: the
/// library default asks at the boundary (Auto-and-Snapshot are
/// always explicit host decisions), deferring to the snapshot when
/// nobody answers.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PromptUpdateConfig {
    /// Boundary policy override. `None` keeps the baseline (`Ask`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<PromptUpdatePolicy>,
    /// How long an `Ask` decision may wait for an answer, in
    /// milliseconds. `None` resolves to a finite default bound so an
    /// unattended ask defers instead of hanging; an explicit `0`
    /// waits indefinitely while an interactive responder is attached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_timeout_ms: Option<u64>,
    /// Compress the history produced under the previous header before
    /// adopting a new one at a task boundary. `None` resolves to
    /// enabled; an explicit `false` keeps the boundary note only,
    /// without a summary call.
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

/// Finite default wait for an `Ask` decision when no bound is
/// configured, so unattended boundaries defer instead of hanging.
pub const DEFAULT_ASK_TIMEOUT_MS: u64 = 300_000;

/// Default lifetime of a remembered deferral: one day. Hosts can
/// override the bound through `deferred_candidate_ttl_ms`.
pub const DEFAULT_DEFERRED_CANDIDATE_TTL_MS: u64 = 24 * 60 * 60 * 1000;

impl PromptUpdateConfig {
    /// Effective boundary policy with the baseline applied.
    pub fn resolved_policy(&self) -> PromptUpdatePolicy {
        self.policy.unwrap_or_default()
    }

    /// Effective ask wait bound. Unconfigured resolves to
    /// [`DEFAULT_ASK_TIMEOUT_MS`]; an explicit `0` means wait
    /// without a bound.
    pub fn resolved_ask_timeout_ms(&self) -> Option<u64> {
        match self.ask_timeout_ms {
            Some(0) => None,
            Some(ms) => Some(ms),
            None => Some(DEFAULT_ASK_TIMEOUT_MS),
        }
    }

    /// Whether history compression runs before an adoption.
    /// Unconfigured resolves to enabled (still gated by the minimum
    /// history size); an explicit `false` keeps note-only adoption.
    pub fn compress_before_adopt_enabled(&self) -> bool {
        self.compress_before_adopt.unwrap_or(true)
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
    fn default_asks_with_finite_timeout() {
        let config = PromptUpdateConfig::default();
        assert_eq!(config.resolved_policy(), PromptUpdatePolicy::Ask);
        assert_eq!(
            config.resolved_ask_timeout_ms(),
            Some(DEFAULT_ASK_TIMEOUT_MS)
        );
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
        assert!(config.compress_before_adopt_enabled());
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
