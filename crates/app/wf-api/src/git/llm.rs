//! Side-channel commit message suggestion built from the current diff.
//!
//! Nothing is written to the index or repository. Missing profile, empty
//! diff, timeout and gateway failures all converge to `None`.

use std::time::Duration;

use wf_types::llm::{new_llm_request, LlmGenerationParams, LlmThinkingConfig, ThinkingLevel};
use wf_types::message::Message;

use super::queries::{diff_staged, diff_unstaged};
use super::types::DiffFileView;
use crate::infra::context::ApiContext;

const COMMIT_TIMEOUT_MS: u64 = 15_000;
const COMMIT_TEMPERATURE: f64 = 0.2;
const MAX_CONTEXT_CHARS: usize = 12_000;
const MAX_FILE_LINES: usize = 60;
const MAX_MESSAGE_CHARS: usize = 4000;
const COMMIT_INSTRUCTIONS: &str = "Write a git commit message for the staged and unstaged changes below. First line: concise subject in the imperative mood, at most 72 characters. Then optionally a blank line and a short body. Reply with the commit message only, no code fences, no quotes, no extra explanation.";

fn append_file(lines: &mut Vec<String>, file: &DiffFileView, side: &str, budget: &mut usize) {
    let header = format!(
        "[{side}] {} ({}) +{} -{}",
        file.path, file.kind, file.additions, file.deletions
    );
    if header.len() >= *budget {
        return;
    }
    *budget -= header.len();
    lines.push(header);
    if file.binary {
        return;
    }
    let mut taken = 0usize;
    for hunk in &file.hunks {
        let hunk_line = format!("{}", hunk.header);
        if hunk_line.len() >= *budget {
            return;
        }
        *budget -= hunk_line.len();
        lines.push(hunk_line);
        for line in &hunk.lines {
            if taken >= MAX_FILE_LINES || line.len() >= *budget {
                return;
            }
            *budget -= line.len();
            lines.push(line.clone());
            taken += 1;
        }
    }
}

fn diff_context(staged: &[DiffFileView], unstaged: &[DiffFileView]) -> Option<String> {
    if staged.is_empty() && unstaged.is_empty() {
        return None;
    }
    let mut budget = MAX_CONTEXT_CHARS;
    let mut lines = Vec::new();
    for file in staged {
        append_file(&mut lines, file, "staged", &mut budget);
    }
    for file in unstaged {
        append_file(&mut lines, file, "unstaged", &mut budget);
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

fn sanitize_message(raw: &str) -> Option<String> {
    let mut text = raw.trim().to_string();
    if text.is_empty() {
        return None;
    }
    if text.starts_with("```") {
        let mut lines: Vec<&str> = text.lines().collect();
        if !lines.is_empty() {
            lines.remove(0);
        }
        if lines
            .last()
            .is_some_and(|line| line.trim().starts_with("```"))
        {
            lines.pop();
        }
        text = lines.join("\n");
    }
    if text.len() >= 2 {
        let first = text.as_bytes()[0] as char;
        let last = text.chars().last().unwrap_or(' ');
        if (first == '"' && last == '"')
            || (first == '\'' && last == '\'')
            || (first == '“' && last == '”')
        {
            text = text[1..text.len() - 1].trim().to_string();
        }
    }
    let cleaned: Vec<String> = text
        .lines()
        .map(|line| line.trim_end().to_string())
        .collect();
    let joined = cleaned.join("\n").trim().to_string();
    if joined.is_empty() || joined.eq_ignore_ascii_case("<none>") {
        return None;
    }
    let chars: Vec<char> = joined.chars().collect();
    if chars.len() <= MAX_MESSAGE_CHARS {
        Some(joined)
    } else {
        Some(
            chars[..MAX_MESSAGE_CHARS]
                .iter()
                .collect::<String>()
                .trim()
                .to_string(),
        )
    }
}

fn build_commit_request(profile_id: &str, context: &str) -> wf_types::llm::LlmRequest {
    let system = Message::system_text(COMMIT_INSTRUCTIONS.to_string());
    let user = Message::user_text(context.to_string());
    wf_types::llm::LlmRequest {
        generation: Some(LlmGenerationParams {
            temperature: Some(COMMIT_TEMPERATURE),
            thinking: Some(LlmThinkingConfig {
                level: Some(ThinkingLevel::Low),
                ..Default::default()
            }),
            ..Default::default()
        }),
        execution_id: Some("commit-message".to_string()),
        timeout_ms: Some(COMMIT_TIMEOUT_MS),
        prompt_caching: Some(wf_types::llm::prompt_caching_disabled()),
        ..new_llm_request(profile_id, vec![system, user])
    }
}

/// Suggest one commit message for the request directory, or `None` when the
/// repository has no diff or no default model profile is usable.
pub async fn suggest_commit_message(
    ctx: &ApiContext,
    dir: Option<&std::path::Path>,
) -> Option<String> {
    let staged = diff_staged(ctx, dir, None).unwrap_or_default();
    let unstaged = diff_unstaged(ctx, dir, None).unwrap_or_default();
    let context = diff_context(&staged, &unstaged)?;
    let profile_id = crate::llm::llm_profile::get_default_id(ctx)
        .await
        .ok()
        .flatten()?;
    if profile_id.trim().is_empty() {
        return None;
    }
    let request = build_commit_request(&profile_id, &context);
    let result = tokio::time::timeout(
        Duration::from_millis(COMMIT_TIMEOUT_MS),
        ctx.llm_gateway.generate(&request, None),
    )
    .await;
    let response = match result {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => {
            tracing::debug!(target: "wf_git", error = %error, "commit message side call failed");
            return None;
        }
        Err(_) => {
            tracing::debug!(target: "wf_git", "commit message side call timed out");
            return None;
        }
    };
    let raw = response
        .content
        .as_deref()
        .filter(|text| !text.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| response.message.text_content());
    sanitize_message(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::message::MessageRole;

    #[test]
    fn sanitizes_fences_and_quotes() {
        assert_eq!(
            sanitize_message("```text\nfeat: add x\n```").as_deref(),
            Some("feat: add x")
        );
        assert_eq!(sanitize_message("\"fix: y\"").as_deref(), Some("fix: y"));
        assert_eq!(sanitize_message("   ").as_deref(), None);
        assert_eq!(sanitize_message("<none>").as_deref(), None);
    }

    #[test]
    fn keeps_subject_and_body() {
        assert_eq!(
            sanitize_message("feat: add x\n\nExplain why.  \n").as_deref(),
            Some("feat: add x\n\nExplain why.")
        );
    }

    #[test]
    fn request_carries_instructions_as_system() {
        let request = build_commit_request("profile", "[staged] a.rs");
        let system = request.messages.first().expect("system message");
        assert_eq!(system.role, MessageRole::System);
        assert!(system.text_content().contains("commit message"));
    }

    #[test]
    fn context_is_none_without_changes() {
        assert!(diff_context(&[], &[]).is_none());
    }
}
