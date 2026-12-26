//! Archive re-read observation for the compaction economy.
//!
//! An archive re-read is a `read_archive` tool call whose `archive_ref`
//! points at content that compaction removed from the hot view. The scan
//! covers messages past the sync watermark so every tool call is observed
//! once, and matches references from three sources: active compressed block
//! summaries, the handoff index, and destructive replacement records. The
//! sequence distance from the reference anchor to the latest message is the
//! reuse horizon sample in steps.

use std::collections::HashMap;

use wf_types::message::{CompactionState, Message};

use crate::ingest_preprocess::ARCHIVE_REF_KEY;

fn collect_archive_refs(
    state: &CompactionState,
    messages: &[Message],
    seqs: &[u64],
) -> HashMap<String, u64> {
    let mut refs = HashMap::new();
    for block in state
        .blocks
        .iter()
        .filter(|b| b.active && !b.summary_message_id.is_empty())
    {
        let Some(summary) = messages.iter().find(|m| m.id == block.summary_message_id) else {
            continue;
        };
        let Some(metadata) = summary.metadata.as_ref() else {
            continue;
        };
        let Some(entry) = metadata.get(ARCHIVE_REF_KEY) else {
            continue;
        };
        let anchor = block.spans.iter().map(|span| span.end).max().unwrap_or(0);
        match entry {
            serde_json::Value::String(reference) => {
                refs.insert(reference.clone(), anchor);
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    if let Some(reference) = item.as_str() {
                        refs.insert(reference.to_string(), anchor);
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(handoff) = state.handoff.as_ref() {
        let handoff_seq = messages
            .iter()
            .position(|m| m.id == handoff.handoff_message_id)
            .and_then(|index| seqs.get(index).copied());
        if let Some(anchor) = handoff_seq {
            for entry in &handoff.index {
                if !entry.archive_ref.is_empty() {
                    refs.insert(entry.archive_ref.clone(), anchor);
                }
            }
        }
    }
    for (_, end_seq, reference) in &state.replacement_archives {
        if !reference.is_empty() {
            refs.insert(reference.clone(), *end_seq);
        }
    }
    refs
}

/// Scan messages past `watermark` for `read_archive` tool calls whose
/// archive reference belongs to compacted, handed-off or replaced content.
/// Returns one reuse-distance sample (steps back, at least one) per hit.
pub fn archive_read_observations(
    state: &CompactionState,
    messages: &[Message],
    seqs: &[u64],
    watermark: u64,
) -> Vec<f64> {
    let refs = collect_archive_refs(state, messages, seqs);
    if refs.is_empty() {
        return Vec::new();
    }
    let latest_seq = seqs.iter().copied().max().unwrap_or(0);
    let mut observations = Vec::new();
    for (message, seq) in messages.iter().zip(seqs.iter()) {
        if *seq <= watermark {
            continue;
        }
        let Some(calls) = message.tool_calls.as_ref() else {
            continue;
        };
        for call in calls {
            if call.function.name != "read_archive" {
                continue;
            }
            let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&call.function.arguments)
            else {
                continue;
            };
            let Some(reference) = arguments
                .get("archive_ref")
                .and_then(|value| value.as_str())
            else {
                continue;
            };
            if let Some(anchor) = refs.get(reference) {
                let distance = latest_seq.saturating_sub(*anchor).max(1) as f64;
                observations.push(distance);
            }
        }
    }
    observations
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_types::message::{
        BlockState, CompressionBlock, HandoffArtifact, IndexEntry, LlmFunctionCall, LlmToolCall,
        MessageContentValue, MessageRole, SeqRange,
    };

    fn text_message(id: &str, role: MessageRole) -> Message {
        Message {
            id: id.to_string(),
            role,
            content: MessageContentValue::Text("x".to_string()),
            timestamp: 0,
            tool_call_id: None,
            tool_name: None,
            tool_calls: None,
            thinking: None,
            thinking_signature: None,
            metadata: None,
        }
    }

    fn read_archive_message(id: &str, reference: &str) -> Message {
        let mut message = text_message(id, MessageRole::Assistant);
        message.tool_calls = Some(vec![LlmToolCall {
            id: format!("call-{id}"),
            r#type: "function".to_string(),
            function: LlmFunctionCall {
                name: "read_archive".to_string(),
                arguments: serde_json::json!({ "archive_ref": reference }).to_string(),
            },
            call_id: None,
            thought_signature: None,
        }]);
        message
    }

    fn summary_with_refs(id: &str, refs: serde_json::Value) -> Message {
        let mut message = text_message(id, MessageRole::Assistant);
        message.metadata = Some(HashMap::from([(ARCHIVE_REF_KEY.to_string(), refs)]));
        message
    }

    fn block(id: &str, summary_id: &str, end_seq: u64) -> CompressionBlock {
        CompressionBlock {
            block_id: id.to_string(),
            state: BlockState::Compressed,
            topic: String::new(),
            summary_message_id: summary_id.to_string(),
            spans: vec![SeqRange {
                start: 0,
                end: end_seq,
            }],
            merged_blocks: Vec::new(),
            size_tokens: 100,
            source_tokens: 1000,
            repress_count: 0,
            active: true,
            created_at: 0,
            compressed_at: None,
        }
    }

    #[test]
    fn active_block_summary_refs_produce_observations_past_watermark() {
        let mut state = CompactionState::default();
        state.blocks.push(block("b0", "s0", 3));
        let messages = vec![
            summary_with_refs("s0", serde_json::json!(["a:one", "a:two"])),
            read_archive_message("m1", "a:one"),
            read_archive_message("m2", "a:missing"),
            read_archive_message("m3", "a:two"),
        ];
        let seqs = vec![0, 4, 5, 9];
        let observed = archive_read_observations(&state, &messages, &seqs, 0);
        assert_eq!(observed, vec![6.0, 6.0]);
        // Calls at or below the watermark are already observed.
        let replayed = archive_read_observations(&state, &messages, &seqs, 5);
        assert_eq!(replayed, vec![6.0]);
    }

    #[test]
    fn handoff_index_refs_anchor_on_the_handoff_document() {
        let mut state = CompactionState::default();
        state.handoff = Some(HandoffArtifact {
            handoff_message_id: "handoff".to_string(),
            index: vec![IndexEntry {
                block_id: "b0".to_string(),
                topic: String::new(),
                time_range: String::new(),
                archive_ref: "a:handoff".to_string(),
                keywords: Vec::new(),
                size_tokens: 100,
            }],
            reason: "TEST".to_string(),
            created_at: 0,
            validation_note: None,
        });
        let messages = vec![
            text_message("handoff", MessageRole::System),
            read_archive_message("m1", "a:handoff"),
        ];
        let seqs = vec![10, 16];
        let observed = archive_read_observations(&state, &messages, &seqs, 10);
        assert_eq!(observed, vec![6.0]);
    }

    #[test]
    fn replacement_archive_refs_produce_observations() {
        let mut state = CompactionState::default();
        state
            .replacement_archives
            .push((1, 7, "a:replaced".to_string()));
        let messages = vec![read_archive_message("m1", "a:replaced")];
        let seqs = vec![20];
        let observed = archive_read_observations(&state, &messages, &seqs, 0);
        assert_eq!(observed, vec![13.0]);
    }

    #[test]
    fn non_archive_tools_and_malformed_arguments_are_ignored() {
        let mut state = CompactionState::default();
        state.blocks.push(block("b0", "s0", 1));
        let mut other_tool = read_archive_message("m1", "a:one");
        other_tool.tool_calls.as_mut().expect("calls")[0]
            .function
            .name = "search_history".to_string();
        let mut malformed = read_archive_message("m2", "a:one");
        malformed.tool_calls.as_mut().expect("calls")[0]
            .function
            .arguments = "{not json".to_string();
        let messages = vec![
            summary_with_refs("s0", serde_json::json!("a:one")),
            other_tool,
            malformed,
        ];
        let seqs = vec![0, 3, 4];
        assert!(archive_read_observations(&state, &messages, &seqs, 0).is_empty());
    }
}
