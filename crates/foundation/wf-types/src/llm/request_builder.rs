//! Construction helper for `LlmRequest`.
//!
//! The protocol struct carries a wide tail of optional fields and no
//! `Default` implementation, so every caller used to repeat all of them just
//! to set `profile_id` and `messages`. New protocol fields then had to be
//! threaded through every construction site. This helper gives a single
//! default-carrying entry point; callers override the few fields their path
//! actually needs.

use llm_types::llm::{LlmRequest, LlmRequestCaching, TokenEstimationConfig};
use llm_types::message::Message;

/// Provider retention value for the default short prompt-cache tier.
pub const PROMPT_CACHE_TTL_SHORT: &str = "5m";

/// Provider retention value for the extended prompt-cache tier.
pub const PROMPT_CACHE_TTL_LONG: &str = "1h";

/// Build a request with `profile_id` and `messages` set and every optional
/// field left at its neutral value.
///
/// Callers that need tools, a protocol, timeout or any other non-default field
/// must set it explicitly on the returned value. The helper never infers those
/// from the profile: a tool-free chat request and a tool-carrying agent request
/// are intentionally different paths.
pub fn new_llm_request(profile_id: impl Into<String>, messages: Vec<Message>) -> LlmRequest {
    LlmRequest {
        profile_id: profile_id.into(),
        messages,
        parameters: None,
        generation: None,
        tools: None,
        tool_call_protocol: None,
        locked_tool_call_protocol: None,
        violation_policy: None,
        execution_id: None,
        stream: None,
        dead_loop_detection: None,
        protocol_auto_converted: None,
        timeout_ms: None,
        prompt_caching: None,
        token_estimation: None,
        cached_content: None,
        max_retries: None,
        retry_delay_ms: None,
        extra_headers: None,
        conversation: None,
    }
}

/// Explicit per-request opt-out of prompt caching.
///
/// Profile-level `prompt_caching` is the default for interactive chat, agent
/// loops and workflow nodes. One-shot side calls (titles, recaps, summaries,
/// approval verdicts, RAG synthesis) must not inherit it: their prefix is not
/// reused, so a cache write is pure cost.
pub fn prompt_caching_disabled() -> LlmRequestCaching {
    LlmRequestCaching {
        enabled: false,
        ttl: None,
        key: None,
        retention: None,
    }
}

/// Replace any inherited profile-level prompt caching with an explicit opt-out.
pub fn without_prompt_caching(mut request: LlmRequest) -> LlmRequest {
    request.prompt_caching = Some(prompt_caching_disabled());
    request
}

/// Attach the profile's token-estimation coefficients to a request.
///
/// Request-local estimation (`estimate_request_tokens`, provider count-token
/// fallbacks and gateway metrics) then uses that model's coefficients instead
/// of the global defaults. `None` keeps the defaults.
pub fn with_token_estimation(
    mut request: LlmRequest,
    config: Option<TokenEstimationConfig>,
) -> LlmRequest {
    request.token_estimation = config;
    request
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_leaves_optionals_neutral() {
        let request = new_llm_request("p1", vec![Message::user_text("hi".to_string())]);
        assert_eq!(request.profile_id, "p1");
        assert_eq!(request.messages.len(), 1);
        assert!(request.tools.is_none());
        assert!(request.execution_id.is_none());
        assert!(request.timeout_ms.is_none());
        assert!(request.prompt_caching.is_none());
        assert!(request.token_estimation.is_none());
    }

    #[test]
    fn prompt_caching_opt_out_is_explicit() {
        let request = new_llm_request("p1", vec![Message::user_text("hi".to_string())]);
        let request = without_prompt_caching(request);
        let caching = request.prompt_caching.expect("opt-out must be explicit");
        assert!(!caching.enabled);
        assert!(caching.ttl.is_none());
    }
}
