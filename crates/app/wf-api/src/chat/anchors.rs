//! Manual folding anchors for linear chat sessions.
//!
//! An anchor says "everything up to this message is settled, read the
//! caller-written summary instead". Anchors live in their own table keyed
//! by session; the message history is never rewritten. The turn request
//! and the context-status report project the anchored view; transcripts
//! keep reading the full history with anchor markers.

use std::collections::HashMap;

use wf_storage::adapter::base::BaseStorageAdapter;
use wf_storage::adapter::ChatAnchorStorageAdapter;
use wf_types::message::anchors::{Anchor, AnchorPosition};
use wf_types::{ChatAnchorRecord, Id};

use crate::infra::context::ApiContext;
use crate::infra::error::{ApiError, ApiResult};

/// Anchors of one linear session, oldest first.
pub async fn list_anchors(ctx: &ApiContext, session_id: &str) -> ApiResult<Vec<Anchor>> {
    crate::conversation::require_chat_session(ctx, session_id).await?;
    crate::conversation::store::require_linear_shape(ctx, session_id).await?;
    let records = ctx
        .storage
        .chat_anchor
        .list_by_session(session_id)
        .await
        .map_err(ApiError::from)?;
    Ok(records.into_iter().map(|record| record.anchor).collect())
}

/// Anchor the history prefix ending at `end_message_id` to a
/// caller-written summary. `start_message_id` names the first covered
/// message; absent covers from the first message. The range must exist,
/// must be ordered, and must not overlap an existing anchor: the system
/// never guesses segment boundaries.
pub async fn create_anchor(
    ctx: &ApiContext,
    session_id: &str,
    start_message_id: Option<String>,
    end_message_id: String,
    summary: String,
    author: String,
) -> ApiResult<Anchor> {
    crate::conversation::require_chat_session(ctx, session_id).await?;
    crate::conversation::store::require_linear_shape(ctx, session_id).await?;
    let summary = summary.trim().to_string();
    if summary.is_empty() {
        return Err(ApiError::Validation(
            "anchor summary must not be empty".to_string(),
        ));
    }
    let history = crate::agent::agent_message::conversation_history(ctx, session_id, None).await?;
    let end_index = history
        .iter()
        .position(|message| message.id == end_message_id)
        .ok_or_else(|| {
            ApiError::not_found(
                "anchor end message",
                &format!("{session_id}:{end_message_id}"),
            )
        })?;
    let start_index = match start_message_id.as_deref() {
        None => 0,
        Some(start_id) => {
            let index = history
                .iter()
                .position(|message| message.id == start_id)
                .ok_or_else(|| {
                    ApiError::not_found("anchor start message", &format!("{session_id}:{start_id}"))
                })?;
            if index > end_index {
                return Err(ApiError::Validation("anchor range is inverted".to_string()));
            }
            index
        }
    };
    let existing = ctx
        .storage
        .chat_anchor
        .list_by_session(session_id)
        .await
        .map_err(ApiError::from)?;
    for record in &existing {
        if let AnchorPosition::MessageRange {
            start_message_id: kept_start,
            end_message_id: kept_end,
        } = &record.anchor.position
        {
            let kept_end_index = history
                .iter()
                .position(|message| message.id == *kept_end)
                .unwrap_or(usize::MAX);
            let kept_start_index = kept_start
                .as_deref()
                .and_then(|id| history.iter().position(|message| message.id == id))
                .unwrap_or(0);
            if start_index <= kept_end_index && kept_start_index <= end_index {
                return Err(ApiError::Conflict(format!(
                    "anchor range overlaps anchor '{}'",
                    record.anchor.id
                )));
            }
        }
    }
    let author = author.trim().to_string();
    let anchor = Anchor {
        id: wf_common::generate_id(),
        position: AnchorPosition::MessageRange {
            start_message_id,
            end_message_id,
        },
        summary,
        author: if author.is_empty() {
            "user".to_string()
        } else {
            author
        },
        created_at: wf_common::now(),
        origin: wf_types::message::anchors::AnchorOrigin::Manual,
    };
    ctx.storage
        .chat_anchor
        .save(&ChatAnchorRecord {
            id: Id::from(anchor.id.clone()),
            session_id: Id::from(session_id.to_string()),
            anchor: anchor.clone(),
        })
        .await
        .map_err(ApiError::from)?;
    Ok(anchor)
}

/// Drop one anchor. Messages are untouched; the projection falls back to
/// the raw range. Returns whether an anchor was removed.
pub async fn delete_anchor(ctx: &ApiContext, session_id: &str, anchor_id: &str) -> ApiResult<bool> {
    crate::conversation::require_chat_session(ctx, session_id).await?;
    crate::conversation::store::require_linear_shape(ctx, session_id).await?;
    let existing = ctx
        .storage
        .chat_anchor
        .list_by_session(session_id)
        .await
        .map_err(ApiError::from)?;
    if !existing.iter().any(|record| record.anchor.id == anchor_id) {
        return Ok(false);
    }
    ctx.storage
        .chat_anchor
        .delete(anchor_id)
        .await
        .map_err(ApiError::from)?;
    Ok(true)
}

/// Project the anchored view over a timestamp-ordered history: one
/// caller-written summary per covered range in order, then the raw tail.
/// Records that reference missing messages are skipped defensively so a
/// stale anchor can hide nothing.
pub fn apply_linear_anchors(
    history: Vec<wf_types::message::Message>,
    anchors: &[ChatAnchorRecord],
) -> Vec<wf_types::message::Message> {
    if anchors.is_empty() {
        return history;
    }
    let index_of = |id: &str| history.iter().position(|message| message.id == id);
    let mut ranges: Vec<(usize, usize, &str)> = Vec::new();
    for record in anchors {
        if let AnchorPosition::MessageRange {
            start_message_id,
            end_message_id,
        } = &record.anchor.position
        {
            let (Some(end), start) = (
                index_of(end_message_id),
                start_message_id.as_deref().and_then(index_of).unwrap_or(0),
            ) else {
                continue;
            };
            if start > end || end >= history.len() {
                continue;
            }
            ranges.push((start, end, record.anchor.summary.as_str()));
        }
    }
    if ranges.is_empty() {
        return history;
    }
    ranges.sort();
    let mut projected = Vec::new();
    let mut cursor = 0;
    for (start, end, summary) in ranges {
        if end < cursor {
            continue;
        }
        let seg_start = start.max(cursor);
        projected.extend(history[cursor..seg_start].iter().cloned());
        projected.push(wf_types::message::Message::system_text(summary.to_string()));
        cursor = end.saturating_add(1);
        if cursor >= history.len() {
            break;
        }
    }
    projected.extend(history[cursor..].iter().cloned());
    projected
}

/// Copy a session's anchors to its fork, remapping the message ids the
/// fork re-keyed. Anchors that reference missing messages are dropped.
pub async fn copy_anchors_for_fork(
    ctx: &ApiContext,
    source_id: &str,
    forked_id: &str,
    id_map: &HashMap<String, String>,
) -> ApiResult<usize> {
    let existing = ctx
        .storage
        .chat_anchor
        .list_by_session(source_id)
        .await
        .map_err(ApiError::from)?;
    let mut copied = 0;
    for record in existing {
        let AnchorPosition::MessageRange {
            start_message_id,
            end_message_id,
        } = record.anchor.position.clone()
        else {
            continue;
        };
        let Some(new_end) = id_map.get(&end_message_id) else {
            continue;
        };
        let new_start = start_message_id
            .as_deref()
            .and_then(|id| id_map.get(id))
            .cloned();
        let mut anchor = record.anchor.clone();
        anchor.id = wf_common::generate_id();
        anchor.position = AnchorPosition::MessageRange {
            start_message_id: new_start,
            end_message_id: new_end.clone(),
        };
        anchor.created_at = wf_common::now();
        ctx.storage
            .chat_anchor
            .save(&ChatAnchorRecord {
                id: Id::from(anchor.id.clone()),
                session_id: Id::from(forked_id.to_string()),
                anchor,
            })
            .await
            .map_err(ApiError::from)?;
        copied += 1;
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use wf_types::message::{Message, MessageContentValue, MessageRole};

    use super::*;

    fn message(id: &str, body: &str) -> Message {
        Message {
            id: id.to_string(),
            role: MessageRole::User,
            content: MessageContentValue::Text(body.to_string()),
            timestamp: 1,
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }
    }

    fn record(
        session: &str,
        id: &str,
        summary: &str,
        start: Option<&str>,
        end: &str,
    ) -> ChatAnchorRecord {
        ChatAnchorRecord {
            id: Id::from(id.to_string()),
            session_id: Id::from(session.to_string()),
            anchor: Anchor {
                id: id.to_string(),
                position: AnchorPosition::MessageRange {
                    start_message_id: start.map(str::to_string),
                    end_message_id: end.to_string(),
                },
                summary: summary.to_string(),
                author: "tester".to_string(),
                created_at: 1,
                origin: wf_types::message::anchors::AnchorOrigin::Manual,
            },
        }
    }

    fn text_of(message: &Message) -> String {
        match &message.content {
            MessageContentValue::Text(text) => text.clone(),
            _ => String::new(),
        }
    }

    #[test]
    fn anchored_ranges_fold_to_summaries_with_raw_tail() {
        let history = vec![
            message("m0", "q0"),
            message("m1", "a0"),
            message("m2", "q1"),
        ];
        let anchors = vec![record("s", "a1", "first settled", None, "m1")];
        let projected = super::apply_linear_anchors(history, &anchors);
        assert_eq!(projected.len(), 2);
        assert_eq!(text_of(&projected[0]), "first settled");
        assert_eq!(text_of(&projected[1]), "q1");
    }

    #[test]
    fn stale_anchors_are_skipped() {
        let history = vec![message("m0", "q0")];
        let anchors = vec![record("s", "a1", "stale", None, "gone")];
        let projected = super::apply_linear_anchors(history, &anchors);
        assert_eq!(projected.len(), 1);
        assert_eq!(text_of(&projected[0]), "q0");
    }
}
