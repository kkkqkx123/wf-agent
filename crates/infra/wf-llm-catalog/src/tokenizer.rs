//! Per-model default tokenizer resolution.
//!
//! Only models with a public, stable tokenizer are mapped here. Anthropic and
//! Gemini do not publish their tokenizers, and open-model files are not
//! shipped with the binary, so those profiles must configure an explicit
//! backend. Unknown models keep the coefficient heuristic.

use llm_types::llm::{TiktokenEncoding, TokenEstimationConfig, TokenizerKind, TokenizerSpec};

/// Model families that use the `o200k_base` encoding.
const O200K_PREFIXES: &[&str] = &[
    "gpt-4o",
    "chatgpt-4o",
    "gpt-4.1",
    "gpt-4.5",
    "gpt-5",
    "o1",
    "o3",
    "o4",
    "codex-mini",
];

/// Model families that use the `cl100k_base` encoding.
const CL100K_PREFIXES: &[&str] = &[
    "gpt-4",
    "gpt-3.5",
    "gpt-35",
    "text-embedding-3",
    "text-embedding-ada",
    "davinci-002",
    "babbage-002",
];

/// Legacy model families that use the `r50k_base` encoding.
const R50K_PREFIXES: &[&str] = &[
    "text-davinci-003",
    "text-davinci-002",
    "text-curie",
    "text-babbage",
    "text-ada",
    "davinci",
    "curie",
    "babbage",
    "ada",
    "gpt-3",
];

/// Default local tokenizer for a model name, when the model has a public and
/// stable BPE artifact that ships with `tiktoken-rs`.
///
/// Provider namespaces (`openai/gpt-4o`) are stripped. Fine-tuned models and
/// deployment aliases are intentionally not mapped because their tokenizer may
/// differ from the base model.
pub fn default_tokenizer_for_model(model: &str) -> Option<TokenizerSpec> {
    let model = normalize_model_name(model)?;
    let encoding = if O200K_PREFIXES
        .iter()
        .any(|prefix| model.starts_with(prefix))
    {
        TiktokenEncoding::O200kBase
    } else if CL100K_PREFIXES
        .iter()
        .any(|prefix| model.starts_with(prefix))
    {
        TiktokenEncoding::Cl100kBase
    } else if R50K_PREFIXES.iter().any(|prefix| model.starts_with(prefix)) {
        TiktokenEncoding::R50kBase
    } else {
        return None;
    };
    Some(TokenizerSpec {
        kind: TokenizerKind::Tiktoken,
        encoding: Some(encoding),
        path: None,
        add_special_tokens: None,
    })
}

/// Merge a profile's token-estimation config with the model default tokenizer.
///
/// An explicit `tiktoken` or `hf` spec always wins. `auto` (and an absent
/// spec) resolves through [`default_tokenizer_for_model`]. The function
/// returns `None` only when there was no profile config and no default could
/// be resolved, preserving the historical no-override request shape.
pub fn resolve_token_estimation(
    model: &str,
    config: Option<&TokenEstimationConfig>,
) -> Option<TokenEstimationConfig> {
    let mut resolved = config.cloned().unwrap_or_default();
    let use_auto = resolved
        .tokenizer
        .as_ref()
        .map(|spec| spec.kind == TokenizerKind::Auto)
        .unwrap_or(true);
    if use_auto {
        if let Some(spec) = default_tokenizer_for_model(model) {
            resolved.tokenizer = Some(spec);
        }
    }
    if config.is_none() && resolved.tokenizer.is_none() {
        return None;
    }
    Some(resolved)
}

fn normalize_model_name(model: &str) -> Option<String> {
    let short = model.rsplit('/').next()?.trim().to_ascii_lowercase();
    if short.is_empty() || short.starts_with("ft:") || short.contains(":ft-") {
        return None;
    }
    Some(short)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoding_of(model: &str) -> Option<TiktokenEncoding> {
        default_tokenizer_for_model(model).and_then(|spec| spec.encoding)
    }

    #[test]
    fn maps_openai_families() {
        assert_eq!(encoding_of("gpt-4o"), Some(TiktokenEncoding::O200kBase));
        assert_eq!(
            encoding_of("openai/gpt-4o-2024-08-06"),
            Some(TiktokenEncoding::O200kBase)
        );
        assert_eq!(
            encoding_of("gpt-4.1-mini"),
            Some(TiktokenEncoding::O200kBase)
        );
        assert_eq!(encoding_of("o3-mini"), Some(TiktokenEncoding::O200kBase));
        assert_eq!(
            encoding_of("gpt-4-turbo"),
            Some(TiktokenEncoding::Cl100kBase)
        );
        assert_eq!(
            encoding_of("gpt-3.5-turbo"),
            Some(TiktokenEncoding::Cl100kBase)
        );
        assert_eq!(
            encoding_of("text-embedding-3-small"),
            Some(TiktokenEncoding::Cl100kBase)
        );
    }

    #[test]
    fn skips_unknown_finetuned_and_non_openai_models() {
        assert!(default_tokenizer_for_model("claude-sonnet-4").is_none());
        assert!(default_tokenizer_for_model("gemini-2.5-pro").is_none());
        assert!(default_tokenizer_for_model("deepseek-chat").is_none());
        assert!(default_tokenizer_for_model("ft:gpt-4o:acme:custom").is_none());
    }

    #[test]
    fn explicit_spec_wins_and_auto_is_resolved() {
        let explicit = TokenEstimationConfig {
            tokenizer: Some(TokenizerSpec {
                kind: TokenizerKind::Hf,
                path: Some(std::path::PathBuf::from("/tmp/tokenizer.json")),
                ..Default::default()
            }),
            ..Default::default()
        };
        let resolved = resolve_token_estimation("gpt-4o", Some(&explicit)).expect("config");
        assert_eq!(
            resolved.tokenizer.map(|spec| spec.kind),
            Some(TokenizerKind::Hf)
        );

        let auto = TokenEstimationConfig {
            tokenizer: Some(TokenizerSpec {
                kind: TokenizerKind::Auto,
                ..Default::default()
            }),
            ..Default::default()
        };
        let resolved = resolve_token_estimation("gpt-4o", Some(&auto)).expect("config");
        assert_eq!(
            resolved.tokenizer.and_then(|spec| spec.encoding),
            Some(TiktokenEncoding::O200kBase)
        );

        assert!(resolve_token_estimation("deepseek-chat", None).is_none());
        assert!(resolve_token_estimation("gpt-4o", None).is_some());
    }
}
