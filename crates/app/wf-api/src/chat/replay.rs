//! Per-turn frame buffer for linear chat replay.
//!
//! The turn driver records every streamed frame into the session slot as it
//! is produced, so a client that disconnects mid-turn can reattach with
//! `GET .../turn-stream?since=` and receive exactly the frames it missed,
//! then stay on the live tail until the terminal frame. The slot is keyed by
//! session id because turns on one session run single-flight: starting a new
//! turn replaces the slot, which also bounds memory to one bounded buffer per
//! session with idle terminal slots swept on the next start.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{broadcast, Mutex};
use wf_types::events::ExecutionStreamEvent;

/// Maximum buffered frames per session turn. Overflow evicts the oldest
/// frames; a replay cursor older than the retained window fails with a gone
/// signal so the client falls back to a message refresh instead of a gap.
const BUFFER_CAP: usize = 2048;

/// Terminal slots older than this are dropped on the next turn start.
const SLOT_TTL: Duration = Duration::from_secs(30 * 60);

struct TurnSlot {
    generation: u64,
    live: broadcast::Sender<ExecutionStreamEvent>,
    buffer: VecDeque<(u64, ExecutionStreamEvent)>,
    next_seq: u64,
    terminal: bool,
    updated: Instant,
}

/// Late-subscriber view of one buffered turn.
pub struct TurnReplay {
    pub frames: Vec<(u64, ExecutionStreamEvent)>,
    pub terminal: bool,
    pub live: broadcast::Receiver<ExecutionStreamEvent>,
}

/// In-memory registry of in-flight linear chat turns, keyed by session id.
#[derive(Default)]
pub struct ChatTurnRegistry {
    slots: Mutex<HashMap<String, TurnSlot>>,
}

impl ChatTurnRegistry {
    pub fn new() -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
        }
    }

    /// Start a turn: replace the session slot with a fresh buffer and live
    /// channel, and hand back the recorder the driver writes through. The
    /// recorder carries the slot generation so a superseded driver that is
    /// still shutting down cannot pollute the new buffer.
    pub async fn start_turn(self: &Arc<Self>, session_id: &str) -> TurnRecorder {
        let mut slots = self.slots.lock().await;
        let now = Instant::now();
        slots.retain(|_, slot| !(slot.terminal && now.duration_since(slot.updated) > SLOT_TTL));
        let generation = slots
            .get(session_id)
            .map(|slot| slot.generation.wrapping_add(1))
            .unwrap_or(0);
        let (live, _) = broadcast::channel(256);
        slots.insert(
            session_id.to_string(),
            TurnSlot {
                generation,
                live: live.clone(),
                buffer: VecDeque::new(),
                next_seq: 0,
                terminal: false,
                updated: Instant::now(),
            },
        );
        TurnRecorder {
            registry: Arc::clone(self),
            session_id: session_id.to_string(),
            generation,
        }
    }

    async fn record(&self, session_id: &str, generation: u64, event: &ExecutionStreamEvent) {
        let mut slots = self.slots.lock().await;
        let Some(slot) = slots.get_mut(session_id) else {
            return;
        };
        if slot.generation != generation {
            return;
        }
        let seq = slot.next_seq;
        slot.next_seq += 1;
        slot.buffer.push_back((seq, event.clone()));
        while slot.buffer.len() > BUFFER_CAP {
            slot.buffer.pop_front();
        }
        slot.terminal = is_terminal(event);
        slot.updated = Instant::now();
        let _ = slot.live.send(event.clone());
    }

    /// Replay buffered frames at or after `since`, plus a live receiver for
    /// the tail. `None` when the session has no turn recorded; `Err` when the
    /// cursor is outside the servable range (ahead of the tip, or behind the
    /// evicted prefix).
    pub async fn replay(
        &self,
        session_id: &str,
        since: u64,
    ) -> Option<Result<TurnReplay, ReplayCursor>> {
        let slots = self.slots.lock().await;
        let slot = slots.get(session_id)?;
        if since > slot.next_seq {
            return Some(Err(ReplayCursor::Ahead));
        }
        let retained_from = slot.next_seq.saturating_sub(slot.buffer.len() as u64);
        if since < retained_from {
            return Some(Err(ReplayCursor::Gone));
        }
        let frames: Vec<(u64, ExecutionStreamEvent)> = slot
            .buffer
            .iter()
            .filter(|(seq, _)| *seq >= since)
            .cloned()
            .collect();
        Some(Ok(TurnReplay {
            frames,
            terminal: slot.terminal,
            live: slot.live.subscribe(),
        }))
    }
}

/// Why a replay cursor cannot be served from the buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayCursor {
    /// The cursor points past the recorded tip.
    Ahead,
    /// Frames the cursor needs were evicted; refresh from messages instead.
    Gone,
}

/// Cloneable writer the turn driver records every streamed frame through,
/// including the terminal frame.
#[derive(Clone)]
pub struct TurnRecorder {
    registry: Arc<ChatTurnRegistry>,
    session_id: String,
    generation: u64,
}

impl TurnRecorder {
    /// Record one frame into the session buffer and the live channel. Frames
    /// from a superseded driver are dropped by the generation guard.
    pub async fn record(&self, event: &ExecutionStreamEvent) {
        self.registry
            .record(&self.session_id, self.generation, event)
            .await;
    }
}

/// Whether the frame ends the turn; the replay endpoint closes the tail
/// after delivering one of these.
pub fn is_terminal(event: &ExecutionStreamEvent) -> bool {
    matches!(
        event,
        ExecutionStreamEvent::Completed { .. }
            | ExecutionStreamEvent::Failed { .. }
            | ExecutionStreamEvent::Interrupted { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn delta(text: &str) -> ExecutionStreamEvent {
        ExecutionStreamEvent::LlmDelta {
            content: text.to_string(),
        }
    }

    fn done() -> ExecutionStreamEvent {
        ExecutionStreamEvent::Completed {
            result: Value::String("done".to_string()),
            iterations: 0,
        }
    }

    #[tokio::test]
    async fn replay_serves_missed_frames_in_order() {
        let registry = Arc::new(ChatTurnRegistry::new());
        let recorder = registry.start_turn("s1").await;
        recorder.record(&delta("a")).await;
        recorder.record(&delta("b")).await;
        recorder.record(&done()).await;
        let replay = registry
            .replay("s1", 1)
            .await
            .expect("slot recorded")
            .expect("cursor servable");
        assert!(replay.terminal);
        let texts: Vec<String> = replay
            .frames
            .iter()
            .filter_map(|(_, event)| match event {
                ExecutionStreamEvent::LlmDelta { content } => Some(content.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["b".to_string()]);
    }

    #[tokio::test]
    async fn unknown_session_has_no_replay() {
        let registry = ChatTurnRegistry::new();
        assert!(registry.replay("missing", 0).await.is_none());
    }

    #[tokio::test]
    async fn new_turn_resets_the_session_buffer() {
        let registry = Arc::new(ChatTurnRegistry::new());
        let first = registry.start_turn("s1").await;
        first.record(&delta("old")).await;
        let _second = registry.start_turn("s1").await;
        // The superseded recorder must not pollute the fresh buffer.
        first.record(&delta("stale")).await;
        let replay = registry
            .replay("s1", 0)
            .await
            .expect("slot recorded")
            .expect("cursor servable");
        assert!(replay.frames.is_empty());
        assert!(!replay.terminal);
    }
}
